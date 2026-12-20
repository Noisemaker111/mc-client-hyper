//! The JDK VM bootstrap installs System.out and System.err before any
//! application entrypoint. The Rust host supplies those two PrintStreams.
use super::*;
use crate::classloader::SHIM_CLASS_SYSTEM_OUTPUT;
use std::io::{self, Write};

const SYSTEM: &str = "java/lang/System";
const PRINT: &str = "java/io/PrintStream";
const STREAM: &str = "Ljava/io/PrintStream;";
const STDERR: usize = 0;
const TROUBLE: usize = 1;

pub(super) fn install(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
) -> Result<(), ClassLoadError> {
    // System's class initializer stores null before the VM's own bootstrap
    // installs the streams. Keep that initializer ahead of the host bindings.
    if loader.ensure_class_loaded(SYSTEM) {
        loader.ensure_initialized(SYSTEM, rt)?;
    }
    for (name, stderr) in [("out", false), ("err", true)] {
        if loader.resolve_static_field_shim(SYSTEM, name, STREAM, rt).is_some() {
            continue;
        }
        let stream = rt.heap.alloc_instance(SHIM_CLASS_SYSTEM_OUTPUT, 2);
        rt.heap.set_field(stream, STDERR, JValue::I32(i32::from(stderr))).expect("stream field");
        rt.heap.set_field(stream, TROUBLE, JValue::I32(0)).expect("stream field");
        loader.register_static_field(SYSTEM, name, STREAM, JValue::Ref(stream));
    }
    Ok(())
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    loader.restrict_shim_receiver(PRINT, &["println", "checkError"], SHIM_CLASS_SYSTEM_OUTPUT);
    reg(loader, state, count, PRINT, "println", "(Ljava/lang/String;)V", |_, rt, args| {
        let stream = recv_handle(args)?;
        let value = args.get(1).copied().ok_or_else(|| "missing println argument".to_owned())?;
        let text = if is_null_value(value) {
            "null".to_owned()
        } else {
            heap_string(rt, value).ok_or_else(|| "println requires a String".to_owned())?
        };
        let stderr = rt.heap.get_field(stream, STDERR).ok() == Some(JValue::I32(1));
        let ending = if cfg!(windows) { "\r\n" } else { "\n" };
        let write_line = |out: &mut dyn Write| {
            write!(out, "{text}{ending}")?;
            out.flush()
        };
        let written = if stderr {
            write_line(&mut io::stderr().lock())
        } else {
            write_line(&mut io::stdout().lock())
        };
        if written.is_err() {
            rt.heap.set_field(stream, TROUBLE, JValue::I32(1))
                .map_err(|error| format!("invalid PrintStream: {error:?}"))?;
        }
        Ok(None)
    });
    reg(loader, state, count, PRINT, "checkError", "()Z", |_, rt, args| {
        let stream = recv_handle(args)?;
        let trouble = rt.heap.get_field(stream, TROUBLE)
            .map_err(|error| format!("invalid PrintStream: {error:?}"))?;
        Ok(Some(trouble))
    });
}
