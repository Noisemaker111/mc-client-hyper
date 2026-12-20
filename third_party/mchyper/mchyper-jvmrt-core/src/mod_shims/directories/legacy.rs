//! Legacy `java.io` creation and streams (`tools/api-demand`-class failures
//! in the pinned pack), mapped onto the same isolated namespace as the
//! NIO channels. Windows disposition mappings follow JDK 21.0.13:
//! `createFileExclusively0` is `CREATE_NEW` (existing file or directory
//! returns `false`, a missing parent throws `IOException`),
//! `FileOutputStream.open0` without append is `CREATE_ALWAYS`
//! (truncate at open, create when missing) and with append is
//! `OPEN_ALWAYS`; directories and missing parents throw
//! `FileNotFoundException`. `FileInputStream.open0` opens `OPEN_EXISTING`
//! for reading: only an already-isolated regular file opens, missing paths
//! and directories throw `FileNotFoundException`, and nothing is created.
//! Stream state is keyed by the stream's `FileDescriptor` handle, so
//! streams sharing one descriptor share its position and validity;
//! `close0` is the point where the descriptor stops being valid.
//! Nothing here touches the host filesystem.
use super::*;

const FOS: &str = "java/io/FileOutputStream";
const FIS: &str = "java/io/FileInputStream";
const FD: &str = "java/io/FileDescriptor";
const FNF: &str = "java/io/FileNotFoundException";
const IOE: &str = "java/io/IOException";
const IOOBE: &str = "java/lang/IndexOutOfBoundsException";
const SYNC_FAILED: &str = "java/io/SyncFailedException";

pub(super) struct Stream {
    file: PathBuf,
    host: Option<File>,
    append: bool,
    readable: bool,
    writable: bool,
    open: bool,
    position: u64,
}

impl Directories {
    fn stream_len(&self, stream: &Stream) -> Result<u64, String> {
        if let Some(file) = self.files.get(&stream.file) {
            Ok(file.data.len() as u64)
        } else if let Some(host) = stream.host.as_ref() {
            host.metadata()
                .map(|meta| meta.len())
                .map_err(|error| format!("cannot stat backed file: {error}"))
        } else {
            Err("isolated stream lost its file".to_owned())
        }
    }

    /// `CREATE_NEW`: Ok(true) created an empty file, Ok(false) when a file
    /// or directory already occupies the path, Err(IOException) when the
    /// parent is missing or is a regular file.
    pub(super) fn create_exclusively(&mut self, path: PathBuf) -> Result<bool, &'static str> {
        match self.kind(&path) {
            Kind::File | Kind::Directory => Ok(false),
            Kind::Missing => {
                if !self.parent_is_directory(&path) {
                    return Err(IOE);
                }
                self.files.insert(
                    key(&path),
                    IsolatedFile {
                        path,
                        data: Vec::new(),
                    },
                );
                Ok(true)
            }
        }
    }

    /// `FileOutputStream.open0`: CREATE_ALWAYS when not appending (an
    /// existing file is truncated at open), OPEN_ALWAYS when appending.
    /// Err(FileNotFoundException) for a directory or a missing parent.
    pub(super) fn fos_open(
        &mut self,
        fd: ObjHandle,
        path: PathBuf,
        append: bool,
    ) -> Result<(), &'static str> {
        match self.kind(&path) {
            Kind::Directory => return Err(FNF),
            Kind::File => {
                let name = key(&path);
                if !append {
                    if let Some(file) = self.files.get_mut(&name) {
                        file.data.clear();
                    } else {
                        self.files.insert(
                            name,
                            IsolatedFile {
                                path: path.clone(),
                                data: Vec::new(),
                            },
                        );
                    }
                }
            }
            Kind::Missing => {
                if !self.parent_is_directory(&path) {
                    return Err(FNF);
                }
                self.files.insert(
                    key(&path),
                    IsolatedFile {
                        path: path.clone(),
                        data: Vec::new(),
                    },
                );
            }
        }
        self.streams.insert(
            fd,
            Stream {
                file: key(&path),
                host: None,
                append,
                readable: false,
                writable: true,
                open: true,
                position: 0,
            },
        );
        Ok(())
    }

    /// `FileInputStream.open0`: `OPEN_EXISTING` for reading. Only an
    /// already-isolated or backed regular file opens; a missing path
    /// (including a missing parent) and a directory throw
    /// `FileNotFoundException` and create nothing.
    pub(super) fn fis_open_with(
        &mut self,
        fd: ObjHandle,
        path: PathBuf,
        host: Option<File>,
    ) -> Result<(), &'static str> {
        if self.kind(&path) != Kind::File {
            return Err(FNF);
        }
        self.streams.insert(
            fd,
            Stream {
                file: key(&path),
                host,
                append: false,
                readable: true,
                writable: false,
                open: true,
                position: 0,
            },
        );
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn fis_open(&mut self, fd: ObjHandle, path: PathBuf) -> Result<(), &'static str> {
        let host = self.open_backed_read(&path).expect("test open failed");
        self.fis_open_with(fd, path, host)
    }

    fn stream_of(&self, fd: ObjHandle) -> Result<&Stream, String> {
        self.streams
            .get(&fd)
            .ok_or_else(|| "FileDescriptor is not an isolated stream".to_owned())
    }

    /// Reads into `out`, returning the byte count, 0 for an empty output
    /// (accepted even on a closed stream, as in the JDK native, which
    /// checks bounds and length before the handle) or -1 at end of file.
    /// Ok(Err(class)) is the Java exception to throw; Err(String) is a
    /// bridge failure (no isolated stream for the fd).
    pub(super) fn fis_read(
        &mut self,
        fd: ObjHandle,
        out: &mut [u8],
    ) -> Result<Result<i32, &'static str>, String> {
        let stream = self.stream_of(fd)?;
        if out.is_empty() {
            return Ok(Ok(0));
        }
        if !stream.open || !stream.readable {
            return Ok(Err(IOE));
        }
        let file_key = stream.file.clone();
        let position = stream.position;
        let count = if let Some(file) = self.files.get(&file_key) {
            let start = usize::try_from(position)
                .map_err(|_| "isolated stream position overflow".to_owned())?;
            if start >= file.data.len() {
                return Ok(Ok(-1));
            }
            let count = out.len().min(file.data.len() - start);
            out[..count].copy_from_slice(&file.data[start..start + count]);
            count
        } else {
            let Some(host) = self
                .streams
                .get_mut(&fd)
                .expect("stream checked above")
                .host
                .as_mut()
            else {
                return Err("isolated stream lost its file".to_owned());
            };
            let count = read_host_range(host, position, out)?;
            if count == 0 {
                return Ok(Ok(-1));
            }
            count
        };
        // The position is shared by every stream on this descriptor.
        self.streams
            .get_mut(&fd)
            .expect("stream checked above")
            .position = position + count as u64;
        Ok(Ok(count as i32))
    }

    /// Ok(value) is the file length; Ok(Err(IOException)) on a closed
    /// stream; Err(String) is a bridge failure.
    pub(super) fn fis_length(
        &mut self,
        fd: ObjHandle,
    ) -> Result<Result<u64, &'static str>, String> {
        let stream = self.stream_of(fd)?;
        if !stream.open {
            return Ok(Err(IOE));
        }
        Ok(Ok(self.stream_len(stream)?))
    }

    /// Ok(value) is the shared file position; same error split as above.
    pub(super) fn fis_position(
        &mut self,
        fd: ObjHandle,
    ) -> Result<Result<u64, &'static str>, String> {
        let stream = self.stream_of(fd)?;
        if !stream.open {
            return Ok(Err(IOE));
        }
        Ok(Ok(stream.position))
    }

    /// Bytes readable from the current position without blocking; 0 past
    /// the end. Pointer queries work on write-only handles in the JDK.
    pub(super) fn fis_available(
        &mut self,
        fd: ObjHandle,
    ) -> Result<Result<i32, &'static str>, String> {
        let stream = self.stream_of(fd)?;
        if !stream.open {
            return Ok(Err(IOE));
        }
        let remaining = self.stream_len(stream)?.saturating_sub(stream.position);
        Ok(Ok(remaining.min(i32::MAX as u64) as i32))
    }

    /// Moves the shared position by `n` (either direction) and returns
    /// the amount actually moved. Skipping forward past the end is
    /// allowed; moving before the start throws `IOException` and
    /// leaves the position unchanged, as the Windows native does.
    pub(super) fn fis_skip(
        &mut self,
        fd: ObjHandle,
        n: i64,
    ) -> Result<Result<i64, &'static str>, String> {
        let stream = self.stream_of(fd)?;
        if !stream.open {
            return Ok(Err(IOE));
        }
        let target = stream.position as i128 + n as i128;
        if target < 0 || target > i64::MAX as i128 {
            return Ok(Err(IOE));
        }
        self.streams
            .get_mut(&fd)
            .expect("stream checked above")
            .position = target as u64;
        Ok(Ok(n))
    }

    /// Writes to a stream. Ok(Err(class)) is the Java exception to throw;
    /// Err(String) is a bridge failure (no isolated stream for the fd).
    /// An empty write succeeds even on a closed stream, as in the JDK
    /// native, which checks bounds and length before the handle.
    pub(super) fn fos_write(
        &mut self,
        fd: ObjHandle,
        bytes: &[u8],
    ) -> Result<Result<(), &'static str>, String> {
        let stream = self
            .streams
            .get_mut(&fd)
            .ok_or_else(|| "FileOutputStream receiver is not an isolated stream".to_owned())?;
        if bytes.is_empty() {
            return Ok(Ok(()));
        }
        if !stream.open || !stream.writable {
            return Ok(Err(IOE));
        }
        let file = self
            .files
            .get_mut(&stream.file)
            .ok_or_else(|| "isolated stream lost its file".to_owned())?;
        let start = if stream.append {
            file.data.len() as u64
        } else {
            stream.position
        };
        let start =
            usize::try_from(start).map_err(|_| "isolated stream position overflow".to_owned())?;
        let end = start
            .checked_add(bytes.len())
            .filter(|end| *end <= MAX_FILE_BYTES)
            .ok_or_else(|| "isolated file exceeds 64 MiB".to_owned())?;
        if file.data.len() < end {
            file.data
                .try_reserve_exact(end - file.data.len())
                .map_err(|_| "isolated file allocation failed".to_owned())?;
            file.data.resize(end, 0);
        }
        file.data[start..end].copy_from_slice(bytes);
        stream.position = end as u64;
        Ok(Ok(()))
    }

    /// Marks the stream closed. Closing twice is allowed; an fd with no
    /// isolated stream (standard descriptors, fd-wrapped streams) stays a
    /// visible bridge failure instead of a fabricated success.
    pub(super) fn fos_close(&mut self, fd: ObjHandle) -> Result<(), String> {
        let stream = self
            .streams
            .get_mut(&fd)
            .ok_or_else(|| "FileDescriptor is not an isolated stream".to_owned())?;
        stream.open = false;
        stream.host = None;
        Ok(())
    }

    /// Ok(true) runs the sync, Ok(false) reports a closed stream.
    pub(super) fn fos_sync(&mut self, fd: ObjHandle) -> Result<bool, String> {
        let stream = self
            .streams
            .get(&fd)
            .ok_or_else(|| "FileDescriptor is not an isolated stream".to_owned())?;
        Ok(stream.open)
    }

    #[cfg(test)]
    pub(super) fn fos_is_open(&mut self, fd: ObjHandle) -> Result<bool, String> {
        let stream = self
            .streams
            .get(&fd)
            .ok_or_else(|| "FileOutputStream receiver is not an isolated stream".to_owned())?;
        Ok(stream.open)
    }
}

fn fd_of(loader: &ModClassLoader, rt: &McRuntime, stream: ObjHandle) -> Result<ObjHandle, String> {
    loader
        .get_instance_field_by_name(stream, "fd", rt)
        .and_then(|value| value.as_ref())
        .filter(|handle| !handle.is_null())
        .ok_or_else(|| "stream fd is missing".to_owned())
}

fn write_result<T>(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    result: Result<Result<T, &'static str>, String>,
) -> Result<T, ClassLoadError> {
    match result {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(class)) => Err(exception(loader, rt, class)),
        Err(reason) => Err(reason.into()),
    }
}

fn file_path_of(st: &ShimState, rt: &McRuntime, args: &[JValue]) -> Result<String, String> {
    let slot = st
        .directories
        .file_path_slot
        .ok_or_else(|| "uninitialized File.path slot".to_owned())?;
    let file = recv_handle(&args[1..])?;
    rt.heap
        .get_field(file, slot)
        .ok()
        .and_then(|value| heap_string(rt, value))
        .ok_or_else(|| "invalid File.path".to_owned())
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    reg_ctx(
        loader,
        state,
        count,
        WINDOWS,
        "createFileExclusively0",
        "(Ljava/lang/String;)Z",
        |loader, state, rt, args| {
            let raw = str_arg(rt, args, 1)?;
            let mut st = lock(state);
            let path = st.directories.resolve(loader, &raw)?;
            let created = st
                .directories
                .create_exclusively(path)
                .map_err(|class| exception(loader, rt, class))?;
            Ok(Some(JValue::I32(i32::from(created))))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        WINDOWS,
        "getLength0",
        "(Ljava/io/File;)J",
        |loader, state, rt, args| {
            let mut st = lock(state);
            let value = file_path_of(&st, rt, args)?;
            if value.is_empty() {
                return Ok(Some(JValue::I64(0)));
            }
            let path = st.directories.resolve(loader, &value)?;
            let size = st.directories.size_of(&path).unwrap_or(0);
            Ok(Some(JValue::I64(size as i64)))
        },
    );
    // The open native must publish the append flag and a valid handle on
    // the FileDescriptor before the namespace changes, because the
    // constructor's later steps (and FileOutputStream.write) read them
    // back through the Java accessors. Validate the slots first.
    reg_ctx(
        loader,
        state,
        count,
        FOS,
        "open0",
        "(Ljava/lang/String;Z)V",
        |loader, state, rt, args| {
            let fos = recv_handle(args)?;
            let fd = fd_of(loader, rt, fos)?;
            let raw = str_arg(rt, args, 1)?;
            let append = truthy(
                *args
                    .get(2)
                    .ok_or_else(|| "missing append flag".to_owned())?,
            );
            if loader.field_slot_by_name(FD, "handle").is_none()
                || loader.field_slot_by_name(FD, "append").is_none()
            {
                return Err(
                    "missing FileDescriptor handle/append slots for isolated stream"
                        .to_owned()
                        .into(),
                );
            }
            let id = {
                let mut st = lock(state);
                let path = st.directories.resolve(loader, &raw)?;
                if append {
                    st.directories.materialize_if_backed(&path)?;
                }
                st.directories
                    .fos_open(fd, path, append)
                    .map_err(|class| exception(loader, rt, class))?;
                st.directories.stream_ids += 1;
                st.directories.stream_ids
            };
            if !loader.set_instance_field_by_name(fd, "handle", JValue::I64(id as i64), rt)
                || !loader.set_instance_field_by_name(
                    fd,
                    "append",
                    JValue::I32(i32::from(append)),
                    rt,
                )
            {
                return Err("could not publish isolated stream handle".to_owned().into());
            }
            Ok(None)
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        FOS,
        "write",
        "(IZ)V",
        |loader, state, rt, args| {
            let fos = recv_handle(args)?;
            let fd = fd_of(loader, rt, fos)?;
            let byte = i32_arg(args, 1)? as u8;
            let result = lock(state).directories.fos_write(fd, &[byte]);
            write_result(loader, rt, result)?;
            Ok(None)
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        FOS,
        "writeBytes",
        "([BIIZ)V",
        |loader, state, rt, args| {
            let fos = recv_handle(args)?;
            let fd = fd_of(loader, rt, fos)?;
            // The JDK native checks null and bounds before the handle, so
            // an out-of-range write on a closed stream is IndexOutOfBounds
            // and a zero-length write on one is a no-op.
            if args.get(1).copied().is_none_or(is_null_value) {
                return Err(exception(loader, rt, "java/lang/NullPointerException"));
            }
            let array = recv_handle(&args[1..])?;
            let off = i32_arg(args, 2)?;
            let len = i32_arg(args, 3)?;
            let total = array_len_of(rt, array)
                .ok_or_else(|| "writeBytes argument is not an array".to_owned())?;
            let bad = off < 0
                || len < 0
                || (off as usize) > total
                || (len as usize) > total - (off as usize);
            if bad {
                return Err(exception(loader, rt, IOOBE));
            }
            let mut bytes = Vec::with_capacity(len as usize);
            for index in off as usize..off as usize + len as usize {
                let byte = array_elem_of(rt, array, index)
                    .and_then(|value| value.as_i32())
                    .ok_or_else(|| "writeBytes element outside its array".to_owned())?;
                bytes.push(byte as u8);
            }
            let result = lock(state).directories.fos_write(fd, &bytes);
            write_result(loader, rt, result)?;
            Ok(None)
        },
    );
    // `FileInputStream.open0` follows the same publication contract as
    // the output-side open: validate the slots, change the namespace,
    // then publish a valid handle (append is always false) before the
    // constructor's later steps run.
    reg_ctx(
        loader,
        state,
        count,
        FIS,
        "open0",
        "(Ljava/lang/String;)V",
        |loader, state, rt, args| {
            let fis = recv_handle(args)?;
            let fd = fd_of(loader, rt, fis)?;
            let raw = str_arg(rt, args, 1)?;
            if loader.field_slot_by_name(FD, "handle").is_none()
                || loader.field_slot_by_name(FD, "append").is_none()
            {
                return Err(
                    "missing FileDescriptor handle/append slots for isolated stream"
                        .to_owned()
                        .into(),
                );
            }
            let id = {
                let mut st = lock(state);
                let path = st.directories.resolve(loader, &raw)?;
                let host = st.directories.open_backed_read(&path)?;
                st.directories
                    .fis_open_with(fd, path, host)
                    .map_err(|class| exception(loader, rt, class))?;
                st.directories.stream_ids += 1;
                st.directories.stream_ids
            };
            if !loader.set_instance_field_by_name(fd, "handle", JValue::I64(id as i64), rt)
                || !loader.set_instance_field_by_name(fd, "append", JValue::I32(0), rt)
            {
                return Err("could not publish isolated stream handle".to_owned().into());
            }
            Ok(None)
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        FIS,
        "read0",
        "()I",
        |loader, state, rt, args| {
            let fis = recv_handle(args)?;
            let fd = fd_of(loader, rt, fis)?;
            let mut byte = [0u8; 1];
            let result = lock(state).directories.fis_read(fd, &mut byte);
            let count = write_result(loader, rt, result)?;
            // A 1-byte buffer reads one byte or reports EOF (-1).
            let value = if count == 1 {
                i32::from(byte[0])
            } else {
                count
            };
            Ok(Some(JValue::I32(value)))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        FIS,
        "readBytes",
        "([BII)I",
        |loader, state, rt, args| {
            let fis = recv_handle(args)?;
            let fd = fd_of(loader, rt, fis)?;
            // The JDK native checks null and bounds before the handle, so
            // an out-of-range read on a closed stream is
            // IndexOutOfBounds and a zero-length read on one returns 0.
            if args.get(1).copied().is_none_or(is_null_value) {
                return Err(exception(loader, rt, "java/lang/NullPointerException"));
            }
            let array = recv_handle(&args[1..])?;
            let off = i32_arg(args, 2)?;
            let len = i32_arg(args, 3)?;
            let total = array_len_of(rt, array)
                .ok_or_else(|| "readBytes argument is not an array".to_owned())?;
            let bad = off < 0
                || len < 0
                || (off as usize) > total
                || (len as usize) > total - (off as usize);
            if bad {
                return Err(exception(loader, rt, IOOBE));
            }
            let mut bytes = vec![0u8; len as usize];
            let count = {
                let result = lock(state).directories.fis_read(fd, &mut bytes);
                write_result(loader, rt, result)?
            };
            if count > 0 {
                for (index, byte) in bytes[..count as usize].iter().enumerate() {
                    set_array_elem(
                        rt,
                        array,
                        off as usize + index,
                        JValue::I32(i32::from(*byte)),
                    );
                }
            }
            Ok(Some(JValue::I32(count)))
        },
    );
    for (method, desc) in [
        ("length0", "()J"),
        ("position0", "()J"),
        ("available0", "()I"),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            FIS,
            method,
            desc,
            move |loader, state, rt, args| {
                let fis = recv_handle(args)?;
                let fd = fd_of(loader, rt, fis)?;
                let result = {
                    let mut st = lock(state);
                    match method {
                        "length0" => st
                            .directories
                            .fis_length(fd)
                            .map(|r| r.map(|v| JValue::I64(v as i64))),
                        "position0" => st
                            .directories
                            .fis_position(fd)
                            .map(|r| r.map(|v| JValue::I64(v as i64))),
                        _ => st.directories.fis_available(fd).map(|r| r.map(JValue::I32)),
                    }
                };
                let value = write_result(loader, rt, result)?;
                Ok(Some(value))
            },
        );
    }
    reg_ctx(
        loader,
        state,
        count,
        FIS,
        "skip0",
        "(J)J",
        |loader, state, rt, args| {
            let fis = recv_handle(args)?;
            let fd = fd_of(loader, rt, fis)?;
            let n = i64_arg(args, 1)?;
            let result = lock(state).directories.fis_skip(fd, n);
            let value = write_result(loader, rt, result)?;
            Ok(Some(JValue::I64(value)))
        },
    );
    for (owner, name, desc) in [
        (FOS, "initIDs", "()V"),
        (FIS, "initIDs", "()V"),
        (FD, "initIDs", "()V"),
    ] {
        reg(loader, state, count, owner, name, desc, |_, _, _| Ok(None));
    }
    reg(
        loader,
        state,
        count,
        FD,
        "getHandle",
        "(I)J",
        |_, _, args| {
            i32_arg(args, 0)?;
            // Standard descriptors carry no isolated handle; the fd int
            // field installed by the constructor keeps valid() true.
            Ok(Some(JValue::I64(-1)))
        },
    );
    reg(
        loader,
        state,
        count,
        FD,
        "getAppend",
        "(I)Z",
        |_, _, args| {
            i32_arg(args, 0)?;
            Ok(Some(JValue::I32(0)))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        FD,
        "close0",
        "()V",
        |loader, state, rt, args| {
            let fd = recv_handle(args)?;
            lock(state).directories.fos_close(fd)?;
            if !loader.set_instance_field_by_name(fd, "handle", JValue::I64(-1), rt) {
                return Err("could not invalidate closed stream handle"
                    .to_owned()
                    .into());
            }
            Ok(None)
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        FD,
        "sync0",
        "()V",
        |loader, state, rt, args| {
            let fd = recv_handle(args)?;
            let open = lock(state).directories.fos_sync(fd)?;
            if !open {
                return Err(exception(loader, rt, SYNC_FAILED));
            }
            Ok(None)
        },
    );
    // Phantom cleanup never runs in the interpreter and isolated files
    // persist in the namespace, so registering one is unobservable; the
    // explicit close above owns the validity transition.
    reg(
        loader,
        state,
        count,
        "java/io/FileCleanable",
        "register",
        "(Ljava/io/FileDescriptor;)V",
        |_, _, _| Ok(None),
    );
    // FileOutputStream.<clinit> stores this accessor and write() reads the
    // append flag through it; serve the JDK's own field accessors.
    reg_ctx(
        loader,
        state,
        count,
        "jdk/internal/access/SharedSecrets",
        "getJavaIOFileDescriptorAccess",
        "()Ljdk/internal/access/JavaIOFileDescriptorAccess;",
        |loader, state, rt, _| {
            let mut st = lock(state);
            if let Some(handle) = st.directories.fd_access {
                return Ok(Some(JValue::Ref(handle)));
            }
            let handle = loader
                .new_instance("java/io/FileDescriptor$1", rt)
                .map_err(|err| {
                    ClassLoadError::NativeBridgeError(format!(
                        "isolated streams need the indexed JDK: {err}"
                    ))
                })?;
            st.directories.fd_access = Some(handle);
            Ok(Some(JValue::Ref(handle)))
        },
    );
}
