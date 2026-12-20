//! In-memory regular files and the seekable channels that open them.
//! Option checks, open dispositions and channel errors follow JDK 21's
//! Windows channel factory and `FileChannelImpl`. Options outside the
//! observed callers fail as bridge errors instead of being ignored.
use super::*;

pub(super) const DENIED: &str = "java/nio/file/AccessDeniedException";
pub(super) const EXISTS: &str = "java/nio/file/FileAlreadyExistsException";
const ILLEGAL_ARGUMENT: &str = "java/lang/IllegalArgumentException";
const CLOSED: &str = "java/nio/channels/ClosedChannelException";
const NOT_READABLE: &str = "java/nio/channels/NonReadableChannelException";
const NOT_WRITABLE: &str = "java/nio/channels/NonWritableChannelException";
/// Real defaults return a `FileChannel` subclass. Each channel is a fresh
/// instance of the indexed JDK class; the open state lives here.
const FILE_CHANNEL: &str = "java/nio/channels/FileChannel";
const BUFFER: &str = "java/nio/ByteBuffer";
const SEEKABLE: &str = "Ljava/nio/channels/SeekableByteChannel;";

pub(super) struct IsolatedFile {
    pub(super) path: PathBuf,
    pub(super) data: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Options {
    pub(super) read: bool,
    pub(super) write: bool,
    pub(super) append: bool,
    pub(super) truncate: bool,
    pub(super) create: bool,
    pub(super) create_new: bool,
}

#[derive(Debug)]
pub(super) struct Channel {
    file: PathBuf,
    host: Option<File>,
    position: u64,
    read: bool,
    write: bool,
    append: bool,
    open: bool,
}

/// A validated open. Applying it is the only step that changes the namespace.
pub(super) struct Plan {
    path: PathBuf,
    options: Options,
    create: bool,
    backed_file: bool,
}

impl Directories {
    /// Check an open without side effects. Errors are Java exception classes.
    pub(super) fn plan(&self, path: PathBuf, mut o: Options) -> Result<Plan, &'static str> {
        if !o.read && !o.write {
            if o.append {
                o.write = true;
            } else {
                o.read = true;
            }
        }
        if (o.read && o.append) || (o.append && o.truncate) {
            return Err(ILLEGAL_ARGUMENT);
        }
        let file = key(&path);
        // CREATE, CREATE_NEW and TRUNCATE_EXISTING only apply to writers.
        let (create, backed_file) = match self.kind(&path) {
            Kind::Directory => {
                // CreateFile refuses a directory without backup semantics, even
                // for CREATE_NEW.
                return Err(DENIED);
            }
            Kind::File => (false, !self.files.contains_key(&file)),
            Kind::Missing => (true, false),
        };
        if !create && o.write && o.create_new {
            return Err(EXISTS);
        }
        if create && (!(o.write && (o.create || o.create_new)) || !self.parent_is_directory(&path))
        {
            return Err(MISSING);
        }
        Ok(Plan {
            path,
            options: o,
            create,
            backed_file,
        })
    }

    pub(super) fn apply_checked(&mut self, plan: Plan) -> Result<Channel, String> {
        let file = key(&plan.path);
        let o = plan.options;
        let mut host = None;
        if plan.create {
            self.files.insert(
                file.clone(),
                IsolatedFile {
                    path: plan.path,
                    data: Vec::new(),
                },
            );
        } else if o.write && o.truncate {
            if let Some(existing) = self.files.get_mut(&file) {
                existing.data.clear();
            } else {
                self.files.insert(
                    file.clone(),
                    IsolatedFile {
                        path: plan.path,
                        data: Vec::new(),
                    },
                );
            }
        } else if o.write && plan.backed_file {
            self.materialize_if_backed(&plan.path)?;
        } else if plan.backed_file {
            host = self.open_backed_read(&plan.path)?;
        }
        Ok(Channel {
            file,
            host,
            position: 0,
            read: o.read,
            write: o.write,
            append: o.append,
            open: true,
        })
    }

    #[cfg(test)]
    pub(super) fn open(&mut self, path: PathBuf, o: Options) -> Result<Channel, &'static str> {
        let plan = self.plan(path, o)?;
        Ok(self.apply_checked(plan).expect("test open failed"))
    }

    pub(super) fn size_of(&self, path: &Path) -> Option<u64> {
        if let Some(file) = self.files.get(&key(path)) {
            return Some(file.data.len() as u64);
        }
        let backing = self.backing.as_ref()?;
        match backing.host_entry(path).ok().flatten() {
            Some((_, meta)) if meta.is_file() => Some(meta.len()),
            _ => None,
        }
    }

    fn channel_mut(&mut self, handle: ObjHandle) -> Result<&mut Channel, String> {
        self.channels
            .get_mut(&handle)
            .ok_or_else(|| "FileChannel receiver is not an isolated channel".to_owned())
    }

    fn channel_len(&self, channel: &Channel) -> Result<u64, String> {
        if let Some(file) = self.files.get(&channel.file) {
            Ok(file.data.len() as u64)
        } else if let Some(host) = channel.host.as_ref() {
            host.metadata()
                .map(|meta| meta.len())
                .map_err(|error| format!("cannot stat backed file: {error}"))
        } else {
            Err("isolated channel lost its file".to_owned())
        }
    }

    fn session(&mut self, handle: ObjHandle) -> Result<(&mut Channel, &mut IsolatedFile), String> {
        let channel = self
            .channels
            .get_mut(&handle)
            .ok_or_else(|| "FileChannel receiver is not an isolated channel".to_owned())?;
        let file = self
            .files
            .get_mut(&channel.file)
            .ok_or_else(|| "isolated channel lost its file".to_owned())?;
        Ok((channel, file))
    }

    /// `ensureOpen` plus the access check of a data transfer.
    pub(super) fn check(
        &mut self,
        handle: ObjHandle,
        write: bool,
    ) -> Result<Result<(), &'static str>, String> {
        let channel = self.channel_mut(handle)?;
        Ok(if !channel.open {
            Err(CLOSED)
        } else if write && !channel.write {
            Err(NOT_WRITABLE)
        } else if !write && !channel.read {
            Err(NOT_READABLE)
        } else {
            Ok(())
        })
    }

    pub(super) fn write(&mut self, handle: ObjHandle, bytes: &[u8]) -> Result<usize, String> {
        let (channel, file) = self.session(handle)?;
        if channel.append {
            channel.position = file.data.len() as u64;
        }
        let start = usize::try_from(channel.position).map_err(|_| "isolated file too large")?;
        if bytes.is_empty() {
            return Ok(0);
        }
        // This mount stores dense config files. Reject enormous sparse seeks
        // before a single byte can force a multi-gigabyte allocation.
        let end = start
            .checked_add(bytes.len())
            .filter(|end| *end <= MAX_FILE_BYTES)
            .ok_or_else(|| "isolated file exceeds 64 MiB".to_owned())?;
        if file.data.len() < end {
            file.data
                .try_reserve_exact(end - file.data.len())
                .map_err(|_| "isolated file allocation failed".to_owned())?;
            // A write past the end leaves zeros in the gap, as on NTFS.
            file.data.resize(end, 0);
        }
        file.data[start..end].copy_from_slice(bytes);
        channel.position = end as u64;
        Ok(bytes.len())
    }

    /// `None` is end of file. Callers handle an empty destination first.
    pub(super) fn read(
        &mut self,
        handle: ObjHandle,
        max: usize,
    ) -> Result<Option<Vec<u8>>, String> {
        let channel = self
            .channels
            .get_mut(&handle)
            .ok_or_else(|| "FileChannel receiver is not an isolated channel".to_owned())?;
        if let Some(file) = self.files.get(&channel.file) {
            let start = usize::try_from(channel.position).unwrap_or(usize::MAX);
            if start >= file.data.len() {
                return Ok(None);
            }
            let end = file.data.len().min(start.saturating_add(max));
            channel.position = end as u64;
            return Ok(Some(file.data[start..end].to_vec()));
        }
        let Some(host) = channel.host.as_mut() else {
            return Err("isolated channel lost its file".to_owned());
        };
        let len = host
            .metadata()
            .map(|meta| meta.len())
            .map_err(|error| format!("cannot stat backed file: {error}"))?;
        if channel.position >= len {
            return Ok(None);
        }
        let to_read = max.min((len - channel.position).min(usize::MAX as u64) as usize);
        let mut bytes = vec![0u8; to_read];
        let count = read_host_range(host, channel.position, &mut bytes)?;
        if count == 0 {
            return Ok(None);
        }
        bytes.truncate(count);
        channel.position += count as u64;
        Ok(Some(bytes))
    }

    pub(super) fn position(
        &mut self,
        handle: ObjHandle,
        to: Option<i64>,
    ) -> Result<Result<u64, &'static str>, String> {
        let channel = self
            .channels
            .get(&handle)
            .ok_or_else(|| "FileChannel receiver is not an isolated channel".to_owned())?;
        if !channel.open {
            return Ok(Err(CLOSED));
        }
        let result = match to {
            None if channel.append => Ok(self.channel_len(channel)?),
            None => Ok(channel.position),
            Some(p) if p < 0 => Err(ILLEGAL_ARGUMENT),
            Some(p) => Ok(p as u64),
        };
        if let (Some(_), Ok(pos)) = (to, result) {
            self.channel_mut(handle)?.position = pos;
        }
        Ok(result)
    }

    pub(super) fn size(&mut self, handle: ObjHandle) -> Result<Result<u64, &'static str>, String> {
        let channel = self
            .channels
            .get(&handle)
            .ok_or_else(|| "FileChannel receiver is not an isolated channel".to_owned())?;
        Ok(if channel.open {
            Ok(self.channel_len(channel)?)
        } else {
            Err(CLOSED)
        })
    }

    pub(super) fn truncate(
        &mut self,
        handle: ObjHandle,
        size: i64,
    ) -> Result<Result<(), &'static str>, String> {
        let channel = self.channel_mut(handle)?;
        if !channel.open {
            return Ok(Err(CLOSED));
        }
        if size < 0 {
            return Ok(Err(ILLEGAL_ARGUMENT));
        }
        if !channel.write {
            return Ok(Err(NOT_WRITABLE));
        }
        let (_, file) = self.session(handle)?;
        let size = size as u64;
        if size < file.data.len() as u64 {
            file.data.truncate(size as usize);
        }
        self.channel_mut(handle)?.position = self.channel_mut(handle)?.position.min(size);
        Ok(Ok(()))
    }

    /// Closing twice is allowed.
    pub(super) fn close(&mut self, handle: ObjHandle) -> Result<(), String> {
        let channel = self.channel_mut(handle)?;
        channel.open = false;
        channel.host = None;
        Ok(())
    }

    pub(super) fn is_open(&mut self, handle: ObjHandle) -> Result<bool, String> {
        Ok(self.channel_mut(handle)?.open)
    }
}

pub(super) fn parse_options(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    options: &[JValue],
) -> Result<Options, ClassLoadError> {
    let mut parsed = Options::default();
    for &option in options {
        if is_null_value(option) {
            return Err(exception(loader, rt, "java/lang/NullPointerException"));
        }
        let name = [
            "READ",
            "WRITE",
            "APPEND",
            "TRUNCATE_EXISTING",
            "CREATE",
            "CREATE_NEW",
            "DELETE_ON_CLOSE",
            "SPARSE",
            "SYNC",
            "DSYNC",
        ]
        .into_iter()
        .find(|name| loader.get_static(OPEN_OPTION, name) == Some(option));
        let flag = match name {
            Some("READ") => &mut parsed.read,
            Some("WRITE") => &mut parsed.write,
            Some("APPEND") => &mut parsed.append,
            Some("TRUNCATE_EXISTING") => &mut parsed.truncate,
            Some("CREATE") => &mut parsed.create,
            Some("CREATE_NEW") => &mut parsed.create_new,
            Some(other) => {
                return Err(format!("isolated channels do not support {other}").into());
            }
            None => return Err("unsupported isolated channel option".to_owned().into()),
        };
        *flag = true;
    }
    Ok(parsed)
}

/// Allocate after validation but before touching the namespace, so a
/// missing JDK index cannot leave a created file behind a failed open.
pub(super) fn alloc_channel(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
) -> Result<ObjHandle, ClassLoadError> {
    loader.new_instance(FILE_CHANNEL, rt).map_err(|err| {
        ClassLoadError::NativeBridgeError(format!("isolated channels need the indexed JDK: {err}"))
    })
}

struct View {
    array: ObjHandle,
    offset: usize,
    position: usize,
    limit: usize,
    read_only: bool,
    position_slot: usize,
}

fn view(loader: &mut ModClassLoader, rt: &McRuntime, buffer: ObjHandle) -> Result<View, String> {
    let class = loader
        .class_name_of_handle(buffer, rt)
        .filter(|class| class_name_is_assignable(loader, class, BUFFER))
        .ok_or_else(|| "isolated channel buffer is not an indexed ByteBuffer".to_owned())?;
    let (array, offset) =
        super::super::heap_buffer::window(loader, rt, buffer).map_err(|error| error.to_string())?;
    let mut field = |name: &str| -> Result<JValue, String> {
        let slot = loader
            .field_slot_by_name(&class, name)
            .ok_or_else(|| format!("missing ByteBuffer.{name}"))?;
        rt.heap
            .get_field(buffer, slot)
            .map_err(|e| format!("ByteBuffer.{name}: {e:?}"))
    };
    let int = |value: JValue| {
        value
            .as_i32()
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(|| "invalid ByteBuffer index".to_owned())
    };
    let position = int(field("position")?)?;
    let limit = int(field("limit")?)?;
    let read_only = field("isReadOnly")?.as_i32().is_some_and(|v| v != 0);
    let position_slot = loader
        .field_slot_by_name(&class, "position")
        .ok_or_else(|| "missing ByteBuffer.position".to_owned())?;
    Ok(View {
        array,
        offset,
        position,
        limit: limit.max(position),
        read_only,
        position_slot,
    })
}

fn advance(rt: &mut McRuntime, buffer: ObjHandle, view: &View, count: usize) -> Result<(), String> {
    let position = i32::try_from(view.position + count).map_err(|_| "ByteBuffer overflow")?;
    rt.heap
        .set_field(buffer, view.position_slot, JValue::I32(position))
        .map_err(|e| format!("ByteBuffer.position: {e:?}"))
}

fn channel_arg(st: &ShimState, rt: &McRuntime, args: &[JValue]) -> Result<ObjHandle, String> {
    let handle = recv_handle(args)?;
    if !rt.heap.is_live(handle) || !st.directories.channels.contains_key(&handle) {
        return Err("FileChannel receiver is not an isolated channel".into());
    }
    Ok(handle)
}

fn rethrow<T>(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    result: Result<T, &'static str>,
) -> Result<T, ClassLoadError> {
    result.map_err(|class| exception(loader, rt, class))
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    for (method, desc, write) in [
        ("write", "(Ljava/nio/ByteBuffer;)I", true),
        ("read", "(Ljava/nio/ByteBuffer;)I", false),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            FILE_CHANNEL,
            method,
            desc,
            move |loader, state, rt, args| {
                let handle = channel_arg(&lock(state), rt, args)?;
                if args.get(1).copied().is_none_or(is_null_value) {
                    return Err(exception(loader, rt, "java/lang/NullPointerException"));
                }
                let checked = lock(state).directories.check(handle, write)?;
                rethrow(loader, rt, checked)?;
                let buffer = recv_handle(&args[1..])?;
                let view = view(loader, rt, buffer)?;
                if !write && view.read_only {
                    return Err(exception(loader, rt, ILLEGAL_ARGUMENT));
                }
                let range = view.offset + view.position..view.offset + view.limit;
                if write {
                    let mut bytes = Vec::with_capacity(range.len());
                    for index in range {
                        let byte = rt
                            .heap
                            .get_field(view.array, index)
                            .ok()
                            .and_then(|v| v.as_i32())
                            .ok_or_else(|| "ByteBuffer outside its array".to_owned())?;
                        bytes.push(byte as u8);
                    }
                    let written = lock(state).directories.write(handle, &bytes)?;
                    advance(rt, buffer, &view, written)?;
                    return Ok(Some(JValue::I32(written as i32)));
                }
                if range.is_empty() {
                    return Ok(Some(JValue::I32(0)));
                }
                let Some(bytes) = lock(state).directories.read(handle, range.len())? else {
                    return Ok(Some(JValue::I32(-1)));
                };
                for (index, byte) in range.zip(&bytes) {
                    rt.heap
                        .set_field(view.array, index, JValue::I32(i32::from(*byte as i8)))
                        .map_err(|e| format!("ByteBuffer outside its array: {e:?}"))?;
                }
                advance(rt, buffer, &view, bytes.len())?;
                Ok(Some(JValue::I32(bytes.len() as i32)))
            },
        );
    }
    let fc = format!("L{FILE_CHANNEL};");
    for (method, desc, to) in [
        ("position", "()J".to_owned(), false),
        ("position", format!("(J){fc}"), true),
        ("position", format!("(J){SEEKABLE}"), true),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            FILE_CHANNEL,
            method,
            &desc,
            move |loader, state, rt, args| {
                let handle = channel_arg(&lock(state), rt, args)?;
                let target = if to { Some(i64_arg(args, 1)?) } else { None };
                let result = lock(state).directories.position(handle, target)?;
                let position = rethrow(loader, rt, result)?;
                Ok(Some(if to {
                    JValue::Ref(handle)
                } else {
                    JValue::I64(position as i64)
                }))
            },
        );
    }
    for desc in [format!("(J){fc}"), format!("(J){SEEKABLE}")] {
        reg_ctx(
            loader,
            state,
            count,
            FILE_CHANNEL,
            "truncate",
            &desc,
            |loader, state, rt, args| {
                let handle = channel_arg(&lock(state), rt, args)?;
                let result = lock(state)
                    .directories
                    .truncate(handle, i64_arg(args, 1)?)?;
                rethrow(loader, rt, result)?;
                Ok(Some(JValue::Ref(handle)))
            },
        );
    }
    reg_ctx(
        loader,
        state,
        count,
        FILE_CHANNEL,
        "size",
        "()J",
        |loader, state, rt, args| {
            let handle = channel_arg(&lock(state), rt, args)?;
            let result = lock(state).directories.size(handle)?;
            Ok(Some(JValue::I64(rethrow(loader, rt, result)? as i64)))
        },
    );
    for (method, desc) in [("close", "()V"), ("isOpen", "()Z")] {
        reg(
            loader,
            state,
            count,
            FILE_CHANNEL,
            method,
            desc,
            move |state, rt, args| {
                let mut st = lock(state);
                let handle = channel_arg(&st, rt, args)?;
                if method == "close" {
                    st.directories.close(handle)?;
                    return Ok(None);
                }
                let open = st.directories.is_open(handle)?;
                Ok(Some(JValue::I32(i32::from(open))))
            },
        );
    }
    // Abstract FileChannel operations that no observed caller needs.
    for (method, desc) in [
        ("read", "(Ljava/nio/ByteBuffer;J)I"),
        ("write", "(Ljava/nio/ByteBuffer;J)I"),
        ("read", "([Ljava/nio/ByteBuffer;II)J"),
        ("write", "([Ljava/nio/ByteBuffer;II)J"),
        ("force", "(Z)V"),
        ("lock", "(JJZ)Ljava/nio/channels/FileLock;"),
        ("tryLock", "(JJZ)Ljava/nio/channels/FileLock;"),
        (
            "map",
            "(Ljava/nio/channels/FileChannel$MapMode;JJ)Ljava/nio/MappedByteBuffer;",
        ),
        ("transferTo", "(JJLjava/nio/channels/WritableByteChannel;)J"),
        (
            "transferFrom",
            "(Ljava/nio/channels/ReadableByteChannel;JJ)J",
        ),
    ] {
        reg(
            loader,
            state,
            count,
            FILE_CHANNEL,
            method,
            desc,
            move |_, _, _| Err(format!("isolated channels do not support {method}{desc}")),
        );
    }
}
