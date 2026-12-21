//! Shims standing in for `java.nio.file` entry points.

use super::*;

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) files: HashMap<i32, String>,
    pub(super) default_file_system: Option<ObjHandle>,
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    reg(loader, state, count, "java/nio/file/Path", "getFileSystem", "()Ljava/nio/file/FileSystem;", |state, rt, _| {
        let mut st = lock(state);
        let handle = *st.filesystem.default_file_system.get_or_insert_with(|| {
            rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_FILE_SYSTEM, 0)
        });
        Ok(Some(JValue::Ref(handle)))
    });
    reg(loader, state, count, "java/nio/file/FileSystems", "getDefault", "()Ljava/nio/file/FileSystem;", |state, rt, _| {
        let mut st = lock(state);
        let handle = *st.filesystem.default_file_system.get_or_insert_with(|| {
            rt.heap.alloc_instance(crate::classloader::SHIM_CLASS_FILE_SYSTEM, 0)
        });
        Ok(Some(JValue::Ref(handle)))
    });
}
