//! Reference: javap -p -c -s on DataComponentType, $Builder and
//! $Builder$SimpleType in minecraft-1.21.1-named.jar (SHA-256
//! 9bd927a24ab62f15caa9caa6db13d98317169100dc12595637cf93b7f83e7b3e).
//! The builder is reusable. Each SimpleType captures both references at build.

use super::*;
#[cfg(test)]
use crate::mod_shims::codecs::{StreamCodecData, stream_decode, stream_encode};
use crate::classloader::{
    SHIM_CLASS_DATA_COMPONENT_BUILDER, SHIM_CLASS_DATA_COMPONENT_SIMPLE_TYPE,
};

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) data_components: HashMap<i32, String>,
}

const TYPE: &str = "net/minecraft/core/component/DataComponentType";
const COMPONENTS: &str = "net/minecraft/core/component/DataComponents";
const BUILDER: &str = "net/minecraft/core/component/DataComponentType$Builder";
const SIMPLE: &str = "net/minecraft/core/component/DataComponentType$Builder$SimpleType";
const BYTE_BUF_CODECS: &str = "net/minecraft/network/codec/ByteBufCodecs";
const NEW: &str = "()Lnet/minecraft/core/component/DataComponentType$Builder;";
const PERSISTENT: &str =
    "(Lcom/mojang/serialization/Codec;)Lnet/minecraft/core/component/DataComponentType$Builder;";
const NETWORK: &str = "(Lnet/minecraft/network/codec/StreamCodec;)Lnet/minecraft/core/component/DataComponentType$Builder;";
const BUILD: &str = "()Lnet/minecraft/core/component/DataComponentType;";
const FROM_CODEC: &str =
    "(Lcom/mojang/serialization/Codec;)Lnet/minecraft/network/codec/StreamCodec;";
const GET_CODEC: &str = "()Lcom/mojang/serialization/Codec;";
const GET_STREAM: &str = "()Lnet/minecraft/network/codec/StreamCodec;";
const WRAP_CODEC: &str = "(Lcom/mojang/serialization/Codec;)Lcom/mojang/serialization/Codec;";

// Shared prefix of the two shim layouts. The cache flag belongs to Builder only.
const CODEC: usize = 0;
const STREAM: usize = 1;
const CACHE: usize = 2;

fn read(rt: &McRuntime, handle: ObjHandle, slot: usize) -> Result<JValue, String> {
    rt.heap
        .get_field(handle, slot)
        .map_err(|e| format!("component field {slot}: {e:?}"))
}

fn write(rt: &mut McRuntime, handle: ObjHandle, slot: usize, value: JValue) -> Result<(), String> {
    rt.heap
        .set_field(handle, slot, value)
        .map_err(|e| format!("component field {slot}: {e:?}"))
}

fn build(
    loader: &mut ModClassLoader,
    rt: &mut McRuntime,
    builder: ObjHandle,
) -> Result<JValue, ClassLoadError> {
    let mut codec = read(rt, builder, CODEC)?;
    let mut stream = read(rt, builder, STREAM)?;
    if is_null_value(stream) {
        if is_null_value(codec) {
            let exception = rt.heap.alloc_instance(SHIM_CLASS_NULL_POINTER, 1);
            let message = JValue::Ref(rt.heap.alloc_string("Missing Codec for component"));
            loader.invoke_constructor(
                exception,
                "java/lang/NullPointerException",
                "(Ljava/lang/String;)V",
                &[message],
                rt,
            )?;
            return Err(loader.thrown(exception, rt));
        }
        // Builder.lambda$build$0 derives a fresh stream without changing the builder.
        stream = loader
            .invoke_static(
                BYTE_BUF_CODECS,
                "fromCodecWithRegistries",
                FROM_CODEC,
                &[codec],
                rt,
            )?
            .filter(|value| value.as_ref().is_some_and(|h| !h.is_null()))
            .ok_or_else(|| "fromCodecWithRegistries returned no stream codec".to_owned())?;
    }
    if !is_null_value(codec) && truthy(read(rt, builder, CACHE)?) {
        // The stock builder wraps only the persistent side and shares the
        // cache that DataComponents creates for this runtime.
        let cache = loader
            .read_platform_static(COMPONENTS, "ENCODER_CACHE", "Lnet/minecraft/util/EncoderCache;", rt)?
            .as_ref()
            .filter(|handle| !handle.is_null())
            .ok_or_else(|| loader.implicit_exception("java/lang/NullPointerException", rt))?;
        codec = loader
            .invoke_virtual(cache, "wrap", WRAP_CODEC, &[codec], rt)?
            .ok_or_else(|| "EncoderCache.wrap returned no codec".to_owned())?;
    }
    let component = rt
        .heap
        .alloc_instance(SHIM_CLASS_DATA_COMPONENT_SIMPLE_TYPE, 2);
    write(rt, component, CODEC, codec)?;
    write(rt, component, STREAM, stream)?;
    Ok(JValue::Ref(component))
}

pub(super) fn alloc_data_component(
    rt: &mut McRuntime,
    state: &mut ShimState,
    name: &str,
) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_DATA_COMPONENT, 0);
    state.data_component_type.data_components.insert(handle.0, name.to_owned());
    JValue::Ref(handle)
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    reg(loader, state, count, TYPE, "builder", NEW, |_, rt, _| {
        Ok(Some(JValue::Ref(
            rt.heap.alloc_instance(SHIM_CLASS_DATA_COMPONENT_BUILDER, 3),
        )))
    });
    // Direct new Builder() gets the loader's default null-initialized slots.
    reg(
        loader,
        state,
        count,
        BUILDER,
        "<init>",
        "()V",
        |_, _, args| {
            recv_handle(args)?;
            Ok(None)
        },
    );
    for (name, desc, slot, expected) in [
        (
            "persistent",
            PERSISTENT,
            CODEC,
            "com/mojang/serialization/Codec",
        ),
        (
            "networkSynchronized",
            NETWORK,
            STREAM,
            "net/minecraft/network/codec/StreamCodec",
        ),
    ] {
        reg_ctx(
            loader,
            state,
            count,
            BUILDER,
            name,
            desc,
            move |loader, _, rt, args| {
                let builder = recv_handle(args)?;
                let [_, value] = args else {
                    return Err(format!("{BUILDER}.{name} requires one argument").into());
                };
                // Explicit null clears a previous setting. Missing or unrelated
                // arguments must never become a default provider.
                if !is_null_value(*value)
                    && !value
                        .as_ref()
                        .and_then(|h| loader.class_name_of_handle(h, rt))
                        .is_some_and(|actual| class_name_is_assignable(loader, &actual, expected))
                {
                    return Err(format!("{BUILDER}.{name} expected {expected}").into());
                }
                write(rt, builder, slot, *value)?;
                Ok(Some(JValue::Ref(builder)))
            },
        );
    }
    reg(
        loader,
        state,
        count,
        BUILDER,
        "cacheEncoding",
        NEW,
        |_, rt, args| {
            let builder = recv_handle(args)?;
            write(rt, builder, CACHE, JValue::I32(1))?;
            Ok(Some(JValue::Ref(builder)))
        },
    );
    reg_ctx(
        loader,
        state,
        count,
        BUILDER,
        "build",
        BUILD,
        |loader, _, rt, args| build(loader, rt, recv_handle(args)?).map(Some),
    );
    for (name, desc, slot) in [
        ("codec", GET_CODEC, CODEC),
        ("streamCodec", GET_STREAM, STREAM),
    ] {
        reg(
            loader,
            state,
            count,
            SIMPLE,
            name,
            desc,
            move |_, rt, args| Ok(Some(read(rt, recv_handle(args)?, slot)?)),
        );
    }
    reg(
        loader,
        state,
        count,
        SIMPLE,
        "isTransient",
        "()Z",
        |_, rt, args| {
            let codec = read(rt, recv_handle(args)?, CODEC)?;
            Ok(Some(JValue::I32(i32::from(is_null_value(codec)))))
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classloader::SHIM_CLASS_BYTE_BUF;

    struct Fixture {
        loader: ModClassLoader,
        state: Arc<Mutex<ShimState>>,
        rt: McRuntime,
    }

    impl Fixture {
        fn new() -> Self {
            let mut loader = ModClassLoader::new();
            let (_, state) = register_default_mod_shims_with_state(&mut loader);
            Self {
                loader,
                state,
                rt: McRuntime::new(),
            }
        }

        fn builder(&mut self) -> ObjHandle {
            self.loader
                .invoke_static(TYPE, "builder", NEW, &[], &mut self.rt)
                .unwrap()
                .unwrap()
                .as_ref()
                .unwrap()
        }

        fn codec(&mut self, name: &str) -> JValue {
            self.loader
                .resolve_static_field_shim(
                    "com/mojang/serialization/Codec",
                    name,
                    "Lcom/mojang/serialization/codecs/PrimitiveCodec;",
                    &mut self.rt,
                )
                .unwrap()
        }

        fn stream(&mut self, name: &str) -> JValue {
            self.loader
                .resolve_static_field_shim(
                    BYTE_BUF_CODECS,
                    name,
                    "Lnet/minecraft/network/codec/StreamCodec;",
                    &mut self.rt,
                )
                .unwrap()
        }

        fn set(&mut self, builder: ObjHandle, name: &str, desc: &str, args: &[JValue]) {
            assert_eq!(
                self.loader
                    .invoke_virtual(builder, name, desc, args, &mut self.rt)
                    .unwrap(),
                Some(JValue::Ref(builder))
            );
        }

        fn get(&mut self, object: ObjHandle, name: &str, desc: &str) -> JValue {
            self.loader
                .invoke_virtual(object, name, desc, &[], &mut self.rt)
                .unwrap()
                .unwrap()
        }

        fn build(&mut self, builder: ObjHandle) -> ObjHandle {
            self.get(builder, "build", BUILD).as_ref().unwrap()
        }
    }

    #[test]
    fn explicit_stream_survives_reuse_and_round_trips_the_original_value() {
        let mut f = Fixture::new();
        let builder = f.builder();
        let codec = f.codec("STRING");
        let utf = f.stream("STRING_UTF8");
        let int = f.stream("VAR_INT");
        f.set(builder, "persistent", PERSISTENT, &[codec]);
        f.set(builder, "networkSynchronized", NETWORK, &[utf]);
        let first = f.build(builder);
        f.set(builder, "networkSynchronized", NETWORK, &[int]);
        f.set(builder, "persistent", PERSISTENT, &[JValue::Null]);
        f.set(builder, "cacheEncoding", NEW, &[]);
        let second = f.build(builder);
        assert_ne!(first, second);
        assert_eq!(f.get(second, "codec", GET_CODEC), JValue::Null);
        assert_eq!(f.get(second, "streamCodec", GET_STREAM), int);
        assert_eq!(f.get(second, "isTransient", "()Z"), JValue::I32(1));
        assert_eq!(f.get(first, "codec", GET_CODEC), codec);
        assert_eq!(f.get(first, "isTransient", "()Z"), JValue::I32(0));
        let stream = f.get(first, "streamCodec", GET_STREAM);
        assert_eq!(stream, utf);
        let buf = f.rt.heap.alloc_instance(SHIM_CLASS_BYTE_BUF, 0);
        let value = JValue::Ref(f.rt.heap.alloc_string("ore"));
        stream_encode(&mut f.loader, &f.state, &mut f.rt, stream, buf, value).unwrap();
        assert_eq!(lock(&f.state).byte_buf.byte_bufs[&buf.0].data.as_slice(), b"\x03ore");
        let decoded = stream_decode(&mut f.loader, &f.state, &mut f.rt, stream, buf).unwrap();
        assert_eq!(heap_string(&f.rt, decoded).unwrap(), "ore");
    }

    #[test]
    fn clearing_the_stream_derives_a_fresh_registry_codec_on_each_build() {
        let mut f = Fixture::new();
        let builder = f.builder();
        let stream = f.stream("VAR_INT");
        let codec = f.codec("INT");
        f.set(builder, "networkSynchronized", NETWORK, &[stream]);
        f.set(builder, "persistent", PERSISTENT, &[codec]);
        let explicit = f.build(builder);
        assert_eq!(f.get(explicit, "streamCodec", GET_STREAM), stream);
        f.set(builder, "networkSynchronized", NETWORK, &[JValue::Null]);
        let a = f.build(builder);
        let b = f.build(builder);
        let derived = f.get(a, "streamCodec", GET_STREAM);
        assert_ne!(derived, f.get(b, "streamCodec", GET_STREAM));
        assert_eq!(f.get(a, "codec", GET_CODEC), codec);
        let handle = derived.as_ref().unwrap();
        let state = lock(&f.state);
        assert!(
            matches!(state.codecs.stream_codecs.get(&handle.0), Some(StreamCodecData::FromCodec(inner)) if *inner == codec.as_ref().unwrap().0)
        );
        assert_eq!(
            object_prop_get(&state, handle, "with_registries"),
            JValue::I32(1)
        );
    }

    #[test]
    fn missing_codec_throws_and_invalid_providers_cannot_replace_it() {
        let mut f = Fixture::new();
        let builder = f.builder();
        let wrong = JValue::Ref(f.rt.heap.alloc_string("not a codec"));
        for args in [&[][..], &[wrong]] {
            assert!(matches!(
                f.loader
                    .invoke_virtual(builder, "persistent", PERSISTENT, args, &mut f.rt),
                Err(ClassLoadError::NativeBridgeError(_))
            ));
        }
        let err = f
            .loader
            .invoke_virtual(builder, "build", BUILD, &[], &mut f.rt)
            .unwrap_err();
        let ClassLoadError::JavaException { object, class, .. } = err else {
            panic!("expected a catchable Java exception, got {err:?}");
        };
        assert_eq!(class, "java/lang/NullPointerException");
        let message = f.get(object, "getMessage", "()Ljava/lang/String;");
        assert_eq!(
            heap_string(&f.rt, message).unwrap(),
            "Missing Codec for component"
        );
        let codec = f.codec("INT");
        f.set(builder, "persistent", PERSISTENT, &[codec]);
        let recovered = f.build(builder);
        assert_eq!(f.get(recovered, "codec", GET_CODEC), codec);
        let fresh = f.builder();
        assert_ne!(fresh, builder);
        assert!(matches!(
            f.loader.invoke_virtual(fresh, "build", BUILD, &[], &mut f.rt),
            Err(ClassLoadError::JavaException { class, .. }) if class == "java/lang/NullPointerException"
        ));
        f.set(builder, "cacheEncoding", NEW, &[]);
        assert!(
            matches!(f.loader.invoke_virtual(builder, "build", BUILD, &[], &mut f.rt),
            Err(ClassLoadError::FieldNotFound(name)) if name.contains("DataComponents.ENCODER_CACHE"))
        );
    }
}
