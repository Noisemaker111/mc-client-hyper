//! Supply the list contract used by the named Vec3 initializer. The game
//! bytecode owns construction and projection. DFU owns the codec and errors.
use super::*;
use crate::classloader::CapturedLambda;

const RESULT: &str = "com/mojang/serialization/DataResult";
const MESSAGE: &str = "(I)Ljava/lang/String;";
const ADAPTER: &str = "mchyper/runtime/FixedSize";

/// Call after attaching the pinned libraries, before running any game code.
/// Only resolve declarations here. The first getstatic must still run DFU's
/// own initializer and observe its errors.
pub fn bind_platform_codecs(loader: &mut ModClassLoader) -> Result<(), ClassLoadError> {
    const CODEC: &str = "com/mojang/serialization/Codec";
    // JavaOps.getList captures Iterable::forEach. The cold method-reference
    // path otherwise calls the host list shim on a real JDK immutable list,
    // skipping every element. Resolve its interface for virtual dispatch.
    for owner in [
        CODEC,
        "com/mojang/serialization/codecs/PrimitiveCodec",
        "java/lang/Iterable",
    ] {
        if !loader.ensure_class_loaded(owner) {
            return Err(ClassLoadError::ClassNotFound(owner.into()));
        }
    }
    // Codec.DOUBLE has descriptor PrimitiveCodec. The legacy Codec-typed
    // factory has no read/write implementation for Java's ListCodec.
    loader.require_exact_fields(CODEC);
    Ok(())
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    reg(
        loader,
        state,
        count,
        ADAPTER,
        "message",
        MESSAGE,
        |_, rt, args| {
            let size = i32_arg(args, 0)?;
            Ok(Some(JValue::Ref(rt.heap.alloc_string(format!(
                "Input is not a list of {size} elements"
            )))))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        "net/minecraft/Util",
        "fixedSize",
        "(Ljava/util/List;I)Lcom/mojang/serialization/DataResult;",
        |loader, _, rt, args| {
            let list = args[0]
                .as_ref()
                .filter(|h| !h.is_null())
                .ok_or_else(|| loader.implicit_exception("java/lang/NullPointerException", rt))?;
            let size = i32_arg(args, 1)?;
            // Util.fixedSize(List, int) calls size twice on mismatch. Keep
            // callbacks and exceptions observable on user-defined lists.
            let length =
                |loader: &mut ModClassLoader, rt: &mut McRuntime| -> Result<i32, ClassLoadError> {
                    loader
                        .invoke_virtual(list, "size", "()I", &[], rt)?
                        .and_then(|v| v.as_i32())
                        .ok_or_else(|| "missing list length".to_owned().into())
                };
            if length(loader, rt)? == size {
                return loader.invoke_static(
                    RESULT,
                    "success",
                    "(Ljava/lang/Object;)Lcom/mojang/serialization/DataResult;",
                    &args[..1],
                    rt,
                );
            }
            let supplier = JValue::Ref(loader.capture_lambda(
                CapturedLambda {
                    owner: ADAPTER.into(),
                    name: "message".into(),
                    descriptor: MESSAGE.into(),
                    ref_kind: 6,
                    interface_name: "java/util/function/Supplier".into(),
                    sam_name: "get".into(),
                    sam_descriptor: "()Ljava/lang/Object;".into(),
                    captured: vec![args[1]],
                },
                rt,
            ));
            if length(loader, rt)? < size {
                return loader.invoke_static(
                    RESULT,
                    "error",
                    "(Ljava/util/function/Supplier;)Lcom/mojang/serialization/DataResult;",
                    &[supplier],
                    rt,
                );
            }
            let prefix = loader
                .invoke_virtual(
                    list,
                    "subList",
                    "(II)Ljava/util/List;",
                    &[JValue::I32(0), args[1]],
                    rt,
                )?
                .ok_or_else(|| "missing prefix".to_owned())?;
            loader.invoke_static(
                RESULT,
                "error",
                "(Ljava/util/function/Supplier;Ljava/lang/Object;)Lcom/mojang/serialization/DataResult;",
                &[supplier, prefix],
                rt,
            )
        },
    );
}

#[cfg(test)]
mod tests;
