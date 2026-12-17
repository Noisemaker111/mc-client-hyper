//! Stateful host-boundary proofs: every bridge mutates observable host
//! state from non-zero input and exposes that mutation through the
//! public Minecraft / loader surface with zero JVM.

use mchyper_jvmrt_core::classloader::ModClassLoader;
use mchyper_jvmrt_core::heap::{ClassId, JValue, ObjHandle};
use mchyper_jvmrt_core::mc_thunks::McRuntime;
use mchyper_jvmrt_core::mod_shims::{
    register_default_mod_shims_with_probe, HostBoundaryProbe,
};

// ---------- minimal .class assembler for real lambda bytecode ----------

#[derive(Clone, PartialEq)]
enum Cp {
    Utf8(String),
    Class(u16),
    Str(u16),
    Methodref(u16, u16),
    NameAndType(u16, u16),
    MethodHandle(u8, u16),
    MethodType(u16),
    InvokeDynamic(u16, u16),
}

#[derive(Default)]
struct CpBuilder {
    entries: Vec<Option<Cp>>,
}

impl CpBuilder {
    fn new() -> Self {
        Self {
            entries: vec![None],
        }
    }

    fn push(&mut self, entry: Cp) -> u16 {
        if let Some(pos) = self.entries.iter().position(|e| e.as_ref() == Some(&entry)) {
            return pos as u16;
        }
        self.entries.push(Some(entry));
        (self.entries.len() - 1) as u16
    }

    fn utf8(&mut self, text: &str) -> u16 {
        self.push(Cp::Utf8(text.to_owned()))
    }

    fn class(&mut self, name: &str) -> u16 {
        let name_index = self.utf8(name);
        self.push(Cp::Class(name_index))
    }

    fn string(&mut self, text: &str) -> u16 {
        let utf8_index = self.utf8(text);
        self.push(Cp::Str(utf8_index))
    }

    fn nat(&mut self, name: &str, descriptor: &str) -> u16 {
        let name_index = self.utf8(name);
        let descriptor_index = self.utf8(descriptor);
        self.push(Cp::NameAndType(name_index, descriptor_index))
    }

    fn methodref(&mut self, owner: &str, name: &str, descriptor: &str) -> u16 {
        let class_index = self.class(owner);
        let nat_index = self.nat(name, descriptor);
        self.push(Cp::Methodref(class_index, nat_index))
    }

    fn method_handle(&mut self, kind: u8, methodref: u16) -> u16 {
        self.push(Cp::MethodHandle(kind, methodref))
    }

    fn method_type(&mut self, descriptor: &str) -> u16 {
        let descriptor_index = self.utf8(descriptor);
        self.push(Cp::MethodType(descriptor_index))
    }

    fn encode_table(&self, out: &mut Vec<u8>) {
        push_u2(out, self.entries.len() as u16);
        for entry in self.entries.iter().skip(1).flatten() {
            match entry {
                Cp::Utf8(text) => {
                    out.push(1);
                    push_u2(out, text.len() as u16);
                    out.extend_from_slice(text.as_bytes());
                }
                Cp::Class(index) => {
                    out.push(7);
                    push_u2(out, *index);
                }
                Cp::Str(index) => {
                    out.push(8);
                    push_u2(out, *index);
                }
                Cp::Methodref(class_index, nat_index) => {
                    out.push(10);
                    push_u2(out, *class_index);
                    push_u2(out, *nat_index);
                }
                Cp::NameAndType(name_index, descriptor_index) => {
                    out.push(12);
                    push_u2(out, *name_index);
                    push_u2(out, *descriptor_index);
                }
                Cp::MethodHandle(kind, index) => {
                    out.push(15);
                    out.push(*kind);
                    push_u2(out, *index);
                }
                Cp::MethodType(index) => {
                    out.push(16);
                    push_u2(out, *index);
                }
                Cp::InvokeDynamic(bootstrap, nat_index) => {
                    out.push(18);
                    push_u2(out, *bootstrap);
                    push_u2(out, *nat_index);
                }
            }
        }
    }
}

struct MethodSpec {
    name: String,
    descriptor: String,
    max_stack: u16,
    max_locals: u16,
    code: Vec<u8>,
}

fn push_u2(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn push_u4(out: &mut Vec<u8>, value: [u8; 4]) {
    out.extend_from_slice(&value);
}

fn ref_code(op: u8, index: u16) -> Vec<u8> {
    vec![op, (index >> 8) as u8, (index & 0xFF) as u8]
}

fn ldc_code(index: u16) -> Vec<u8> {
    if index < 256 {
        vec![0x12, index as u8]
    } else {
        vec![0x13, (index >> 8) as u8, (index & 0xFF) as u8]
    }
}

fn invokedy_code(index: u16) -> Vec<u8> {
    vec![0xBA, (index >> 8) as u8, (index & 0xFF) as u8, 0, 0]
}

fn bipush(value: i8) -> Vec<u8> {
    vec![0x10, value as u8]
}

fn aload_local(index: u8) -> Vec<u8> {
    if index <= 3 {
        vec![0x2A + index]
    } else {
        vec![0x19, index]
    }
}

fn iload_local(index: u8) -> Vec<u8> {
    if index <= 3 {
        vec![0x1A + index]
    } else {
        vec![0x15, index]
    }
}

fn cat(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

fn build_class(
    cp: &mut CpBuilder,
    name: &str,
    super_name: &str,
    methods: Vec<MethodSpec>,
    bootstraps: Vec<(u16, Vec<u16>)>,
) -> Vec<u8> {
    let this_index = cp.class(name);
    let super_index = cp.class(super_name);
    let code_index = cp.utf8("Code");
    let method_refs: Vec<(u16, u16, u16)> = methods
        .iter()
        .map(|method| (0x0009_u16, cp.utf8(&method.name), cp.utf8(&method.descriptor)))
        .collect();
    let bootstrap_name_index = if bootstraps.is_empty() {
        0
    } else {
        cp.utf8("BootstrapMethods")
    };
    let mut out = Vec::new();
    push_u4(&mut out, [0xCA, 0xFE, 0xBA, 0xBE]);
    push_u2(&mut out, 0);
    push_u2(&mut out, 65);
    cp.encode_table(&mut out);
    push_u2(&mut out, 0x0021);
    push_u2(&mut out, this_index);
    push_u2(&mut out, super_index);
    push_u2(&mut out, 0);
    push_u2(&mut out, 0);
    push_u2(&mut out, method_refs.len() as u16);
    for (method, (access, name_index, descriptor_index)) in methods.iter().zip(&method_refs) {
        push_u2(&mut out, *access);
        push_u2(&mut out, *name_index);
        push_u2(&mut out, *descriptor_index);
        push_u2(&mut out, 1);
        push_u2(&mut out, code_index);
        push_u4(&mut out, (12 + method.code.len() as u32).to_be_bytes());
        push_u2(&mut out, method.max_stack);
        push_u2(&mut out, method.max_locals);
        push_u4(&mut out, (method.code.len() as u32).to_be_bytes());
        out.extend_from_slice(&method.code);
        push_u2(&mut out, 0);
        push_u2(&mut out, 0);
    }
    if bootstraps.is_empty() {
        push_u2(&mut out, 0);
    } else {
        push_u2(&mut out, 1);
        push_u2(&mut out, bootstrap_name_index);
        let payload_len: u32 = bootstraps
            .iter()
            .map(|(_, args)| 4 + 2 * args.len() as u32)
            .sum::<u32>()
            + 2;
        push_u4(&mut out, payload_len.to_be_bytes());
        push_u2(&mut out, bootstraps.len() as u16);
        for (handle_index, args) in &bootstraps {
            push_u2(&mut out, *handle_index);
            push_u2(&mut out, args.len() as u16);
            for arg in args {
                push_u2(&mut out, *arg);
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn lambda_idy(
    cp: &mut CpBuilder,
    bootstraps: &mut Vec<(u16, Vec<u16>)>,
    lambda_meta_handle: u16,
    target_name: &str,
    target_desc: &str,
    sam_desc: &str,
    inst_desc: &str,
    idy_name: &str,
    idy_desc: &str,
) -> u16 {
    let target_ref = cp.methodref("host/BoundaryProbe", target_name, target_desc);
    let target_handle = cp.method_handle(6, target_ref);
    let sam_type = cp.method_type(sam_desc);
    let inst_type = cp.method_type(inst_desc);
    let bootstrap = bootstraps.len() as u16;
    bootstraps.push((lambda_meta_handle, vec![sam_type, target_handle, inst_type]));
    let nat = cp.nat(idy_name, idy_desc);
    cp.push(Cp::InvokeDynamic(bootstrap, nat))
}

fn ctor_interface_desc(arity: usize) -> String {
    match arity {
        1 => "()Ljava/util/function/Function;".to_owned(),
        2 => "()Ljava/util/function/BiFunction;".to_owned(),
        n => format!("()Lcom/mojang/datafixers/util/Function{n};"),
    }
}

fn probe_class_bytes() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let level_set_day = cp.methodref("net/minecraft/world/level/Level", "setDayTime", "(J)V");
    let fml_common = cp.methodref(
        "net/neoforged/fml/event/lifecycle/FMLCommonSetupEvent",
        "enqueueWork",
        "(Ljava/lang/Runnable;)Ljava/util/concurrent/CompletableFuture;",
    );
    let fml_client = cp.methodref(
        "net/neoforged/fml/event/lifecycle/FMLClientSetupEvent",
        "enqueueWork",
        "(Ljava/lang/Runnable;)Ljava/util/concurrent/CompletableFuture;",
    );
    let bytebuf_write_int = cp.methodref(
        "net/minecraft/network/FriendlyByteBuf",
        "writeInt",
        "(I)Lnet/minecraft/network/FriendlyByteBuf;",
    );
    let bytebuf_read_int =
        cp.methodref("net/minecraft/network/FriendlyByteBuf", "readInt", "()I");
    let sb_append_obj = cp.methodref(
        "java/lang/StringBuilder",
        "append",
        "(Ljava/lang/Object;)Ljava/lang/StringBuilder;",
    );
    let lambdameta = cp.methodref(
        "java/lang/invoke/LambdaMetafactory",
        "metafactory",
        "(Ljava/lang/invoke/MethodHandles$Lookup;Ljava/lang/String;Ljava/lang/invoke/MethodType;Ljava/lang/invoke/MethodType;Ljava/lang/invoke/MethodHandle;Ljava/lang/invoke/MethodType;)Ljava/lang/invoke/CallSite;",
    );
    let lambda_meta_handle = cp.method_handle(6, lambdameta);
    let supplied = cp.string("supplied-value");

    let mut bootstraps = Vec::new();
    let runnable_idy = lambda_idy(
        &mut cp,
        &mut bootstraps,
        lambda_meta_handle,
        "lambda$setDayTime",
        "(Lnet/minecraft/world/level/Level;)V",
        "()V",
        "(Lnet/minecraft/world/level/Level;)V",
        "run",
        "(Lnet/minecraft/world/level/Level;)Ljava/lang/Runnable;",
    );
    let supply_idy = lambda_idy(
        &mut cp,
        &mut bootstraps,
        lambda_meta_handle,
        "lambda$supply",
        "()Ljava/lang/Object;",
        "()Ljava/lang/Object;",
        "()Ljava/lang/Object;",
        "get",
        "()Ljava/util/function/Supplier;",
    );
    let mut getter_idys = Vec::new();
    for index in 1..=6 {
        getter_idys.push(lambda_idy(
            &mut cp,
            &mut bootstraps,
            lambda_meta_handle,
            &format!("field{index}"),
            "(I)I",
            "(Ljava/lang/Object;)Ljava/lang/Object;",
            "(I)I",
            "apply",
            "()Ljava/util/function/Function;",
        ));
    }
    let mut ctor_idys = Vec::new();
    for arity in 1..=6 {
        let target_desc = format!("({})I", "I".repeat(arity));
        let sam_desc = format!(
            "({})Ljava/lang/Object;",
            "Ljava/lang/Object;".repeat(arity)
        );
        ctor_idys.push(lambda_idy(
            &mut cp,
            &mut bootstraps,
            lambda_meta_handle,
            &format!("combine{arity}"),
            &target_desc,
            &sam_desc,
            &target_desc,
            "apply",
            &ctor_interface_desc(arity),
        ));
    }
    let bi_idy = lambda_idy(
        &mut cp,
        &mut bootstraps,
        lambda_meta_handle,
        "biTarget",
        "(Ljava/lang/StringBuilder;Ljava/lang/Object;Ljava/lang/Object;)V",
        "(Ljava/lang/Object;Ljava/lang/Object;)V",
        "(Ljava/lang/StringBuilder;)V",
        "accept",
        "(Ljava/lang/StringBuilder;)Ljava/util/function/BiConsumer;",
    );
    let negate_idy = lambda_idy(
        &mut cp,
        &mut bootstraps,
        lambda_meta_handle,
        "negate",
        "(I)I",
        "(Ljava/lang/Object;)Ljava/lang/Object;",
        "(I)I",
        "apply",
        "()Ljava/util/function/Function;",
    );
    let encoder_idy = lambda_idy(
        &mut cp,
        &mut bootstraps,
        lambda_meta_handle,
        "lambda$encodeInt",
        "(Lnet/minecraft/network/FriendlyByteBuf;I)V",
        "(Ljava/lang/Object;Ljava/lang/Object;)V",
        "(Lnet/minecraft/network/FriendlyByteBuf;I)V",
        "encode",
        "()Lnet/minecraft/network/codec/StreamEncoder;",
    );
    let decoder_idy = lambda_idy(
        &mut cp,
        &mut bootstraps,
        lambda_meta_handle,
        "lambda$decodeInt",
        "(Lnet/minecraft/network/FriendlyByteBuf;)I",
        "(Ljava/lang/Object;)Ljava/lang/Object;",
        "(Lnet/minecraft/network/FriendlyByteBuf;)I",
        "decode",
        "()Lnet/minecraft/network/codec/StreamDecoder;",
    );

    let mut methods = Vec::new();
    methods.push(MethodSpec {
        name: "lambda$setDayTime".to_owned(),
        descriptor: "(Lnet/minecraft/world/level/Level;)V".to_owned(),
        max_stack: 4,
        max_locals: 1,
        code: cat(&[
            aload_local(0),
            bipush(77),
            vec![0x85],
            ref_code(0xB6, level_set_day),
            vec![0xB1],
        ]),
    });
    methods.push(MethodSpec {
        name: "lambda$supply".to_owned(),
        descriptor: "()Ljava/lang/Object;".to_owned(),
        max_stack: 1,
        max_locals: 0,
        code: cat(&[ldc_code(supplied), vec![0xB0]]),
    });
    for index in 1..=6_i32 {
        methods.push(MethodSpec {
            name: format!("field{index}"),
            descriptor: "(I)I".to_owned(),
            max_stack: 2,
            max_locals: 1,
            code: cat(&[
                iload_local(0),
                bipush(index as i8),
                vec![0x60, 0xAC],
            ]),
        });
    }
    for arity in 1..=6_usize {
        let descriptor = format!("({})I", "I".repeat(arity));
        let mut code = Vec::new();
        for offset in 0..arity {
            code.extend(iload_local(offset as u8));
            code.extend(bipush((offset + 1) as i8));
            code.push(0x68);
            if offset > 0 {
                code.push(0x60);
            }
        }
        code.push(0xAC);
        methods.push(MethodSpec {
            name: format!("combine{arity}"),
            descriptor,
            max_stack: 4,
            max_locals: arity as u16,
            code,
        });
    }
    methods.push(MethodSpec {
        name: "biTarget".to_owned(),
        descriptor: "(Ljava/lang/StringBuilder;Ljava/lang/Object;Ljava/lang/Object;)V".to_owned(),
        max_stack: 3,
        max_locals: 3,
        code: cat(&[
            aload_local(0),
            aload_local(1),
            ref_code(0xB6, sb_append_obj),
            vec![0x57],
            aload_local(0),
            aload_local(2),
            ref_code(0xB6, sb_append_obj),
            vec![0x57],
            vec![0xB1],
        ]),
    });
    methods.push(MethodSpec {
        name: "negate".to_owned(),
        descriptor: "(I)I".to_owned(),
        max_stack: 2,
        max_locals: 1,
        code: cat(&[
            vec![0x03],
            iload_local(0),
            vec![0x64, 0xAC],
        ]),
    });
    methods.push(MethodSpec {
        name: "lambda$encodeInt".to_owned(),
        descriptor: "(Lnet/minecraft/network/FriendlyByteBuf;I)V".to_owned(),
        max_stack: 2,
        max_locals: 2,
        code: cat(&[
            aload_local(0),
            iload_local(1),
            ref_code(0xB6, bytebuf_write_int),
            vec![0x57],
            vec![0xB1],
        ]),
    });
    methods.push(MethodSpec {
        name: "lambda$decodeInt".to_owned(),
        descriptor: "(Lnet/minecraft/network/FriendlyByteBuf;)I".to_owned(),
        max_stack: 1,
        max_locals: 1,
        code: cat(&[
            aload_local(0),
            ref_code(0xB6, bytebuf_read_int),
            vec![0xAC],
        ]),
    });
    let enqueue_desc = "(Ljava/lang/Object;Lnet/minecraft/world/level/Level;)Ljava/util/concurrent/CompletableFuture;";
    methods.push(MethodSpec {
        name: "enqueueCommon".to_owned(),
        descriptor: enqueue_desc.to_owned(),
        max_stack: 2,
        max_locals: 2,
        code: cat(&[
            aload_local(0),
            aload_local(1),
            invokedy_code(runnable_idy),
            ref_code(0xB6, fml_common),
            vec![0xB0],
        ]),
    });
    methods.push(MethodSpec {
        name: "enqueueClient".to_owned(),
        descriptor: enqueue_desc.to_owned(),
        max_stack: 2,
        max_locals: 2,
        code: cat(&[
            aload_local(0),
            aload_local(1),
            invokedy_code(runnable_idy),
            ref_code(0xB6, fml_client),
            vec![0xB0],
        ]),
    });
    methods.push(MethodSpec {
        name: "supply".to_owned(),
        descriptor: "()Ljava/util/function/Supplier;".to_owned(),
        max_stack: 1,
        max_locals: 0,
        code: cat(&[invokedy_code(supply_idy), vec![0xB0]]),
    });
    for (index, idy) in getter_idys.iter().enumerate() {
        methods.push(MethodSpec {
            name: format!("getter{}", index + 1),
            descriptor: "()Ljava/util/function/Function;".to_owned(),
            max_stack: 1,
            max_locals: 0,
            code: cat(&[invokedy_code(*idy), vec![0xB0]]),
        });
    }
    for (index, idy) in ctor_idys.iter().enumerate() {
        methods.push(MethodSpec {
            name: format!("ctor{}", index + 1),
            descriptor: ctor_interface_desc(index + 1),
            max_stack: 1,
            max_locals: 0,
            code: cat(&[invokedy_code(*idy), vec![0xB0]]),
        });
    }
    methods.push(MethodSpec {
        name: "runnable".to_owned(),
        descriptor: "(Lnet/minecraft/world/level/Level;)Ljava/lang/Runnable;".to_owned(),
        max_stack: 1,
        max_locals: 1,
        code: cat(&[
            aload_local(0),
            invokedy_code(runnable_idy),
            vec![0xB0],
        ]),
    });
    methods.push(MethodSpec {
        name: "biConsumer".to_owned(),
        descriptor: "(Ljava/lang/StringBuilder;)Ljava/util/function/BiConsumer;".to_owned(),
        max_stack: 1,
        max_locals: 1,
        code: cat(&[
            aload_local(0),
            invokedy_code(bi_idy),
            vec![0xB0],
        ]),
    });
    methods.push(MethodSpec {
        name: "negateFunction".to_owned(),
        descriptor: "()Ljava/util/function/Function;".to_owned(),
        max_stack: 1,
        max_locals: 0,
        code: cat(&[invokedy_code(negate_idy), vec![0xB0]]),
    });
    methods.push(MethodSpec {
        name: "encoder".to_owned(),
        descriptor: "()Lnet/minecraft/network/codec/StreamEncoder;".to_owned(),
        max_stack: 1,
        max_locals: 0,
        code: cat(&[invokedy_code(encoder_idy), vec![0xB0]]),
    });
    methods.push(MethodSpec {
        name: "decoder".to_owned(),
        descriptor: "()Lnet/minecraft/network/codec/StreamDecoder;".to_owned(),
        max_stack: 1,
        max_locals: 0,
        code: cat(&[invokedy_code(decoder_idy), vec![0xB0]]),
    });

    build_class(
        &mut cp,
        "host/BoundaryProbe",
        "java/lang/Object",
        methods,
        bootstraps,
    )
}

// ---------- host fixture ----------

const LEVEL: &str = "net/minecraft/world/level/Level";
const SERVER_LEVEL: &str = "net/minecraft/server/level/ServerLevel";
const ITEM_ENTITY: &str = "net/minecraft/world/entity/item/ItemEntity";
const ITEM_STACK: &str = "net/minecraft/world/item/ItemStack";
const BLOCK_POS: &str = "net/minecraft/core/BlockPos";
const BLOCK_STATE: &str = "net/minecraft/world/level/block/state/BlockState";
const RESOURCE_LOCATION: &str = "net/minecraft/resources/ResourceLocation";
const RESOURCE_KEY: &str = "net/minecraft/resources/ResourceKey";
const REGISTRY_ACCESS: &str = "net/minecraft/core/RegistryAccess";
const REGISTRY: &str = "net/minecraft/core/Registry";
const DEFERRED_REGISTER: &str = "net/neoforged/neoforge/registries/DeferredRegister";
const DEFERRED_ITEMS: &str = "net/neoforged/neoforge/registries/DeferredRegister$Items";
const DEFERRED_BLOCKS: &str = "net/neoforged/neoforge/registries/DeferredRegister$Blocks";
const DEFERRED_ITEM: &str = "net/neoforged/neoforge/registries/DeferredItem";
const DEFERRED_BLOCK: &str = "net/neoforged/neoforge/registries/DeferredBlock";
const LITERAL_BUILDER: &str = "com/mojang/brigadier/builder/LiteralArgumentBuilder";
const COMMAND_SOURCE: &str = "net/minecraft/commands/CommandSourceStack";
const SERVER: &str = "net/minecraft/server/MinecraftServer";
const PLAYER_LIST: &str = "net/minecraft/server/players/PlayerList";
const COMPLETABLE_FUTURE: &str = "java/util/concurrent/CompletableFuture";
const STREAM_CODEC: &str = "net/minecraft/network/codec/StreamCodec";
const FRIENDLY_BYTE_BUF: &str = "net/minecraft/network/FriendlyByteBuf";

const PLAY_SOUND_DDD: &str =
    "(Lnet/minecraft/world/entity/player/Player;DDDLnet/minecraft/sounds/SoundEvent;Lnet/minecraft/sounds/SoundSource;FF)V";
const PLAY_SOUND_POS: &str =
    "(Lnet/minecraft/world/entity/player/Player;Lnet/minecraft/core/BlockPos;Lnet/minecraft/sounds/SoundEvent;Lnet/minecraft/sounds/SoundSource;FF)V";

struct Host {
    loader: ModClassLoader,
    rt: McRuntime,
    probe: HostBoundaryProbe,
}

impl Host {
    fn new() -> Self {
        let mut loader = ModClassLoader::new();
        let (_count, probe) = register_default_mod_shims_with_probe(&mut loader);
        Self {
            loader,
            rt: McRuntime::new(),
            probe,
        }
    }

    fn call(&mut self, owner: &str, name: &str, descriptor: &str, args: &[JValue]) -> JValue {
        match self
            .loader
            .invoke_static(owner, name, descriptor, args, &mut self.rt)
        {
            Ok(Some(value)) => value,
            Ok(None) => JValue::Null,
            Err(err) => panic!("{owner}.{name}{descriptor} failed: {err}"),
        }
    }

    fn static_field(&mut self, owner: &str, name: &str, descriptor: &str) -> JValue {
        self.loader
            .resolve_static_field_shim(owner, name, descriptor, &mut self.rt)
            .unwrap_or_else(|| panic!("missing static field {owner}.{name}"))
    }

    fn define_probe(&mut self) {
        self.loader
            .define_class_bytes(&probe_class_bytes())
            .expect("define host/BoundaryProbe");
    }

    fn alloc(&mut self) -> ObjHandle {
        self.rt.heap.alloc_instance(ClassId::OBJECT, 0)
    }

    fn alloc_ref(&mut self) -> JValue {
        JValue::Ref(self.alloc())
    }

    fn object_array(&mut self, values: &[JValue]) -> JValue {
        let handle = self.loader.alloc_object_array(&mut self.rt, values);
        JValue::Ref(handle)
    }

    fn class_object(&mut self, name: &str) -> JValue {
        self.loader.class_object_for_name(name, &mut self.rt)
    }

    fn string(&mut self, text: &str) -> JValue {
        JValue::Ref(self.rt.heap.alloc_string(text.to_owned()))
    }

    fn text(&self, value: JValue) -> String {
        let handle = value
            .as_ref()
            .unwrap_or_else(|| panic!("expected string handle, got {value:?}"));
        self.rt.heap.java_string(handle).expect("java string").to_owned()
    }

    fn int(value: JValue) -> i32 {
        value
            .as_i32()
            .unwrap_or_else(|| panic!("expected i32, got {value:?}"))
    }

    fn long(value: JValue) -> i64 {
        value
            .as_i64()
            .unwrap_or_else(|| panic!("expected i64, got {value:?}"))
    }

    fn double(value: JValue) -> f64 {
        value
            .as_f64()
            .unwrap_or_else(|| panic!("expected f64, got {value:?}"))
    }
}

fn new_block_pos(host: &mut Host, x: i32, y: i32, z: i32) -> JValue {
    let pos = host.alloc();
    host.call(
        BLOCK_POS,
        "<init>",
        "(III)V",
        &[JValue::Ref(pos), JValue::I32(x), JValue::I32(y), JValue::I32(z)],
    );
    JValue::Ref(pos)
}

fn new_block_state(host: &mut Host) -> JValue {
    let state = host.alloc();
    host.call(BLOCK_STATE, "<init>", "()V", &[JValue::Ref(state)]);
    JValue::Ref(state)
}

fn new_resource_location(host: &mut Host, namespace: &str, path: &str) -> JValue {
    let namespace = host.string(namespace);
    let path = host.string(path);
    host.call(
        RESOURCE_LOCATION,
        "fromNamespaceAndPath",
        "(Ljava/lang/String;Ljava/lang/String;)Lnet/minecraft/resources/ResourceLocation;",
        &[namespace, path],
    )
}

fn resource_location_text(host: &mut Host, location: JValue) -> String {
    let value = host.call(
        RESOURCE_LOCATION,
        "toString",
        "()Ljava/lang/String;",
        &[location],
    );
    host.text(value)
}

fn new_byte_buf(host: &mut Host) -> JValue {
    let buf = host.alloc();
    host.call(FRIENDLY_BYTE_BUF, "<init>", "()V", &[JValue::Ref(buf)]);
    JValue::Ref(buf)
}

fn composite_desc(arity: usize) -> String {
    let mut desc = "(".to_owned();
    for _ in 0..arity {
        desc.push_str("Lnet/minecraft/network/codec/StreamCodec;Ljava/util/function/Function;");
    }
    match arity {
        1 => desc.push_str("Ljava/util/function/Function;"),
        2 => desc.push_str("Ljava/util/function/BiFunction;"),
        n => desc.push_str(&format!("Lcom/mojang/datafixers/util/Function{n};")),
    }
    desc.push_str(")Lnet/minecraft/network/codec/StreamCodec;");
    desc
}

// ---------- proofs ----------

#[test]
fn level_world_host_boundaries_are_stateful() {
    let mut host = Host::new();
    let level = JValue::Ref(host.alloc());
    let level_handle = level.as_ref().expect("level handle");
    let player = host.alloc_ref();
    let sound_a = host.alloc_ref();
    let sound_b = host.alloc_ref();
    let source = host.alloc_ref();

    // Level.playSound(Player, x, y, z, SoundEvent, SoundSource, volume, pitch).
    host.call(
        LEVEL,
        "playSound",
        PLAY_SOUND_DDD,
        &[
            level,
            player,
            JValue::F64(1.5),
            JValue::F64(64.25),
            JValue::F64(-3.75),
            sound_a,
            source,
            JValue::F64(0.8),
            JValue::F64(1.2),
        ],
    );
    assert_eq!(Host::int(host.probe.object_prop(level_handle, "sound_count")), 1);
    assert_eq!(host.probe.object_prop(level_handle, "last_sound").as_ref(), sound_a.as_ref());
    assert_eq!(Host::double(host.probe.object_prop(level_handle, "last_sound_volume")), 0.8);
    assert_eq!(Host::double(host.probe.object_prop(level_handle, "last_sound_pitch")), 1.2);
    assert_eq!(Host::double(host.probe.object_prop(level_handle, "last_sound_x")), 1.5);
    assert_eq!(Host::double(host.probe.object_prop(level_handle, "last_sound_y")), 64.25);
    assert_eq!(Host::double(host.probe.object_prop(level_handle, "last_sound_z")), -3.75);

    // Level.playSound(Player, BlockPos, SoundEvent, SoundSource, volume, pitch).
    let pos = new_block_pos(&mut host, 4, 70, -9);
    host.call(
        LEVEL,
        "playSound",
        PLAY_SOUND_POS,
        &[
            level,
            JValue::Null,
            pos,
            sound_b,
            source,
            JValue::F64(0.5),
            JValue::F64(0.75),
        ],
    );
    assert_eq!(Host::int(host.probe.object_prop(level_handle, "sound_count")), 2);
    assert_eq!(host.probe.object_prop(level_handle, "last_sound").as_ref(), sound_b.as_ref());
    assert_eq!(host.probe.object_prop(level_handle, "last_sound_pos"), pos);
    assert_eq!(Host::double(host.probe.object_prop(level_handle, "last_sound_x")), 4.0);
    assert_eq!(Host::double(host.probe.object_prop(level_handle, "last_sound_y")), 70.0);
    assert_eq!(Host::double(host.probe.object_prop(level_handle, "last_sound_z")), -9.0);
    assert_eq!(Host::double(host.probe.object_prop(level_handle, "last_sound_pitch")), 0.75);

    // Level.addFreshEntity(Entity) + getEntitiesOfClass observation.
    let entity = host.alloc_ref();
    let added = host.call(
        LEVEL,
        "addFreshEntity",
        "(Lnet/minecraft/world/entity/Entity;)Z",
        &[level, entity],
    );
    assert_eq!(Host::int(added), 1);
    assert_eq!(Host::int(host.probe.object_prop(level_handle, "entity_count")), 1);
    assert_eq!(host.probe.object_prop(level_handle, "last_entity").as_ref(), entity.as_ref());
    let rejected = host.call(
        LEVEL,
        "addFreshEntity",
        "(Lnet/minecraft/world/entity/Entity;)Z",
        &[level, JValue::Null],
    );
    assert_eq!(Host::int(rejected), 0);
    assert_eq!(Host::int(host.probe.object_prop(level_handle, "entity_count")), 1);
    let entities = host.call(
        LEVEL,
        "getEntitiesOfClass",
        "(Ljava/lang/Class;Lnet/minecraft/world/phys/AABB;)Ljava/util/List;",
        &[level, JValue::Null, JValue::Null],
    );
    assert_eq!(Host::int(host.call("java/util/ArrayList", "size", "()I", &[entities])), 1);
    let stored_entity = host.call(
        "java/util/ArrayList",
        "get",
        "(I)Ljava/lang/Object;",
        &[entities, JValue::I32(0)],
    );
    assert_eq!(stored_entity.as_ref(), entity.as_ref());

    // Level.addParticle(ParticleOptions, x, y, z, dx, dy, dz).
    let particle_a = host.alloc_ref();
    let particle_b = host.alloc_ref();
    host.call(
        LEVEL,
        "addParticle",
        "(Lnet/minecraft/core/particles/ParticleOptions;DDDDDD)V",
        &[
            level,
            particle_a,
            JValue::F64(1.25),
            JValue::F64(2.5),
            JValue::F64(3.75),
            JValue::F64(0.1),
            JValue::F64(0.2),
            JValue::F64(0.3),
        ],
    );
    assert_eq!(Host::int(host.probe.object_prop(level_handle, "particle_count")), 1);
    assert_eq!(host.probe.object_prop(level_handle, "last_particle").as_ref(), particle_a.as_ref());
    assert_eq!(Host::double(host.probe.object_prop(level_handle, "last_particle_x")), 1.25);
    assert_eq!(Host::double(host.probe.object_prop(level_handle, "last_particle_y")), 2.5);
    assert_eq!(Host::double(host.probe.object_prop(level_handle, "last_particle_z")), 3.75);
    host.call(
        LEVEL,
        "addParticle",
        "(Lnet/minecraft/core/particles/ParticleOptions;DDDDDD)V",
        &[
            level,
            particle_b,
            JValue::F64(9.5),
            JValue::F64(8.5),
            JValue::F64(7.5),
            JValue::F64(0.4),
            JValue::F64(0.5),
            JValue::F64(0.6),
        ],
    );
    assert_eq!(Host::int(host.probe.object_prop(level_handle, "particle_count")), 2);
    assert_eq!(host.probe.object_prop(level_handle, "last_particle").as_ref(), particle_b.as_ref());
    assert_eq!(Host::double(host.probe.object_prop(level_handle, "last_particle_x")), 9.5);

    // Level.sendBlockUpdated(BlockPos, old, new, flags) mutates getBlockState.
    let update_pos = new_block_pos(&mut host, 2, 3, 4);
    let old_state = new_block_state(&mut host);
    let new_state = new_block_state(&mut host);
    host.call(
        LEVEL,
        "sendBlockUpdated",
        "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/world/level/block/state/BlockState;I)V",
        &[level, update_pos, old_state, new_state, JValue::I32(3)],
    );
    let after_update = host.call(
        LEVEL,
        "getBlockState",
        "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/state/BlockState;",
        &[level, update_pos],
    );
    assert_eq!(after_update.as_ref(), new_state.as_ref());
    assert_eq!(host.probe.object_prop(level_handle, "last_block_update_state").as_ref(), new_state.as_ref());
    assert_eq!(Host::int(host.probe.object_prop(level_handle, "last_block_update_flags")), 3);
    host.call(
        LEVEL,
        "sendBlockUpdated",
        "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/world/level/block/state/BlockState;I)V",
        &[level, update_pos, new_state, old_state, JValue::I32(1)],
    );
    let after_second = host.call(
        LEVEL,
        "getBlockState",
        "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/state/BlockState;",
        &[level, update_pos],
    );
    assert_eq!(after_second.as_ref(), old_state.as_ref());
    assert_eq!(Host::int(host.probe.object_prop(level_handle, "last_block_update_flags")), 1);

    // Level.isClientSide reads per-level state; ServerLevel/ClientLevel are fixed.
    assert_eq!(Host::int(host.call(LEVEL, "isClientSide", "()Z", &[level])), 0);
    host.probe.set_level_client_side(level_handle, true);
    assert_eq!(Host::int(host.call(LEVEL, "isClientSide", "()Z", &[level])), 1);
    host.probe.set_level_client_side(level_handle, false);
    assert_eq!(Host::int(host.call(LEVEL, "isClientSide", "()Z", &[level])), 0);
    let client_level = host.alloc_ref();
    let server_level = host.alloc_ref();
    assert_eq!(
        Host::int(host.call("net/minecraft/client/multiplayer/ClientLevel", "isClientSide", "()Z", &[client_level])),
        1
    );
    assert_eq!(
        Host::int(host.call(SERVER_LEVEL, "isClientSide", "()Z", &[server_level])),
        0
    );

    // Level.getGameTime state and Level.getDayTime/setDayTime state.
    host.probe.set_level_game_time(level_handle, 4242);
    assert_eq!(Host::long(host.call(LEVEL, "getGameTime", "()J", &[level])), 4242);
    host.probe.set_level_game_time(level_handle, 8080);
    assert_eq!(Host::long(host.call(LEVEL, "getGameTime", "()J", &[level])), 8080);
    assert_eq!(Host::long(host.call(LEVEL, "getDayTime", "()J", &[level])), 0);
    host.call(LEVEL, "setDayTime", "(J)V", &[level, JValue::I64(6000)]);
    assert_eq!(Host::long(host.call(LEVEL, "getDayTime", "()J", &[level])), 6000);
    host.call(LEVEL, "setDayTime", "(J)V", &[level, JValue::I64(12500)]);
    assert_eq!(Host::long(host.call(LEVEL, "getDayTime", "()J", &[level])), 12500);
    host.call(SERVER_LEVEL, "setDayTime", "(J)V", &[server_level, JValue::I64(9000)]);
    assert_eq!(Host::long(host.call(SERVER_LEVEL, "getDayTime", "()J", &[server_level])), 9000);

    // Level.dimension caches one ResourceKey per level.
    let dimension = host.call(LEVEL, "dimension", "()Lnet/minecraft/resources/ResourceKey;", &[level]);
    let dimension_handle = dimension.as_ref().expect("dimension key");
    let dimension_again = host.call(LEVEL, "dimension", "()Lnet/minecraft/resources/ResourceKey;", &[level]);
    assert_eq!(dimension_again.as_ref(), Some(dimension_handle));
    assert_eq!(host.probe.object_prop(level_handle, "dimension").as_ref(), Some(dimension_handle));
    let location = host.call(
        RESOURCE_KEY,
        "location",
        "()Lnet/minecraft/resources/ResourceLocation;",
        &[dimension],
    );
    assert_eq!(resource_location_text(&mut host, location), "minecraft:overworld");
    let other_level = host.alloc_ref();
    let other_dimension = host.call(LEVEL, "dimension", "()Lnet/minecraft/resources/ResourceKey;", &[other_level]);
    assert_ne!(other_dimension.as_ref(), Some(dimension_handle));

    // ServerLevel.sendParticles accumulates particle state and returns 1.
    let server_particle_a = host.alloc_ref();
    let server_particle_b = host.alloc_ref();
    let send_desc = "(Lnet/minecraft/core/particles/ParticleOptions;DDDIDDDD)I";
    let sent = host.call(
        SERVER_LEVEL,
        "sendParticles",
        send_desc,
        &[
            server_level,
            server_particle_a,
            JValue::F64(1.0),
            JValue::F64(2.0),
            JValue::F64(3.0),
            JValue::I32(4),
            JValue::F64(0.1),
            JValue::F64(0.2),
            JValue::F64(0.3),
            JValue::F64(0.4),
        ],
    );
    assert_eq!(Host::int(sent), 1);
    let server_handle = server_level.as_ref().expect("server level handle");
    assert_eq!(Host::int(host.probe.object_prop(server_handle, "particle_count")), 1);
    assert_eq!(
        host.probe.object_prop(server_handle, "last_particle").as_ref(),
        server_particle_a.as_ref()
    );
    host.call(
        SERVER_LEVEL,
        "sendParticles",
        send_desc,
        &[
            server_level,
            server_particle_b,
            JValue::F64(5.0),
            JValue::F64(6.0),
            JValue::F64(7.0),
            JValue::I32(8),
            JValue::F64(0.5),
            JValue::F64(0.6),
            JValue::F64(0.7),
            JValue::F64(0.8),
        ],
    );
    assert_eq!(Host::int(host.probe.object_prop(server_handle, "particle_count")), 2);
    assert_eq!(
        host.probe.object_prop(server_handle, "last_particle").as_ref(),
        server_particle_b.as_ref()
    );
}

#[test]
fn entity_player_and_item_entity_host_boundaries_are_stateful() {
    let mut host = Host::new();
    let player = host.alloc_ref();
    let player_handle = player.as_ref().expect("player handle");
    let abilities = host.call(
        "net/minecraft/world/entity/player/Player",
        "getAbilities",
        "()Lnet/minecraft/world/entity/player/Abilities;",
        &[player],
    );
    let abilities_handle = abilities.as_ref().expect("abilities handle");
    assert_eq!(
        Host::int(host.call("net/minecraft/world/entity/player/Player", "isCreative", "()Z", &[player])),
        0
    );
    assert_eq!(
        Host::int(host.call("net/minecraft/world/entity/player/Player", "isSpectator", "()Z", &[player])),
        0
    );
    host.probe.set_object_prop(abilities_handle, "instabuild", JValue::I32(1));
    assert_eq!(
        Host::int(host.call("net/minecraft/world/entity/player/Player", "isCreative", "()Z", &[player])),
        1
    );
    assert_eq!(
        Host::int(host.call("net/minecraft/world/entity/player/Player", "isSpectator", "()Z", &[player])),
        0
    );
    host.probe.set_object_prop(abilities_handle, "instabuild", JValue::I32(0));
    host.probe.set_object_prop(abilities_handle, "spectator", JValue::I32(1));
    assert_eq!(
        Host::int(host.call("net/minecraft/world/entity/player/Player", "isCreative", "()Z", &[player])),
        0
    );
    assert_eq!(
        Host::int(host.call("net/minecraft/world/entity/player/Player", "isSpectator", "()Z", &[player])),
        1
    );
    assert_eq!(host.probe.object_prop(player_handle, "abilities").as_ref(), Some(abilities_handle));

    let server_player = host.alloc_ref();
    let server_player_handle = server_player.as_ref().expect("server player handle");
    assert_eq!(
        Host::int(host.call("net/minecraft/server/level/ServerPlayer", "isCreative", "()Z", &[server_player])),
        0
    );
    host.probe.set_object_prop(server_player_handle, "creative", JValue::I32(1));
    assert_eq!(
        Host::int(host.call("net/minecraft/server/level/ServerPlayer", "isCreative", "()Z", &[server_player])),
        1
    );
    host.probe.set_object_prop(server_player_handle, "spectator", JValue::I32(1));
    assert_eq!(
        Host::int(host.call("net/minecraft/server/level/ServerPlayer", "isSpectator", "()Z", &[server_player])),
        1
    );

    // Entity.level caches per entity and shares the same Level state.
    let entity = host.alloc_ref();
    let first_level = host.call(
        "net/minecraft/world/entity/Entity",
        "level",
        "()Lnet/minecraft/world/level/Level;",
        &[entity],
    );
    let first_level_handle = first_level.as_ref().expect("entity level");
    let second_level = host.call(
        "net/minecraft/world/entity/Entity",
        "level",
        "()Lnet/minecraft/world/level/Level;",
        &[entity],
    );
    assert_eq!(second_level.as_ref(), Some(first_level_handle));
    host.call(LEVEL, "setDayTime", "(J)V", &[first_level, JValue::I64(5555)]);
    let third_level = host.call(
        "net/minecraft/world/entity/Entity",
        "level",
        "()Lnet/minecraft/world/level/Level;",
        &[entity],
    );
    assert_eq!(third_level.as_ref(), Some(first_level_handle));
    assert_eq!(Host::long(host.call(LEVEL, "getDayTime", "()J", &[third_level])), 5555);
    let other_entity = host.alloc_ref();
    let other_level = host.call(
        "net/minecraft/world/entity/Entity",
        "level",
        "()Lnet/minecraft/world/level/Level;",
        &[other_entity],
    );
    assert_ne!(other_level.as_ref(), Some(first_level_handle));

    // ServerPlayer.level caches per player independently.
    let sp_level = host.call(
        "net/minecraft/server/level/ServerPlayer",
        "level",
        "()Lnet/minecraft/world/level/Level;",
        &[server_player],
    );
    let sp_level_handle = sp_level.as_ref().expect("server player level");
    let sp_level_again = host.call(
        "net/minecraft/server/level/ServerPlayer",
        "level",
        "()Lnet/minecraft/world/level/Level;",
        &[server_player],
    );
    assert_eq!(sp_level_again.as_ref(), Some(sp_level_handle));
    host.call(LEVEL, "setDayTime", "(J)V", &[sp_level, JValue::I64(7777)]);
    assert_eq!(Host::long(host.call(LEVEL, "getDayTime", "()J", &[sp_level])), 7777);
    assert_ne!(Some(sp_level_handle), first_level.as_ref());

    // ItemEntity constructor stores level / coordinates / item stack.
    let item_entity = host.alloc();
    let item_entity_ref = JValue::Ref(item_entity);
    let item_level = host.alloc_ref();
    let stack = host.alloc();
    let stack_ref = JValue::Ref(stack);
    host.call(ITEM_STACK, "<init>", "()V", &[stack_ref]);
    host.call(ITEM_STACK, "setCount", "(I)V", &[stack_ref, JValue::I32(17)]);
    host.call(
        ITEM_ENTITY,
        "<init>",
        "(Lnet/minecraft/world/level/Level;DDDLnet/minecraft/world/item/ItemStack;)V",
        &[
            item_entity_ref,
            item_level,
            JValue::F64(12.5),
            JValue::F64(64.0),
            JValue::F64(-7.25),
            stack_ref,
        ],
    );
    let stored_level = host.call(
        ITEM_ENTITY,
        "level",
        "()Lnet/minecraft/world/level/Level;",
        &[item_entity_ref],
    );
    assert_eq!(stored_level.as_ref(), item_level.as_ref());
    assert_eq!(Host::double(host.call(ITEM_ENTITY, "getX", "()D", &[item_entity_ref])), 12.5);
    assert_eq!(Host::double(host.call(ITEM_ENTITY, "getY", "()D", &[item_entity_ref])), 64.0);
    assert_eq!(Host::double(host.call(ITEM_ENTITY, "getZ", "()D", &[item_entity_ref])), -7.25);
    let stored_item = host.call(
        ITEM_ENTITY,
        "getItem",
        "()Lnet/minecraft/world/item/ItemStack;",
        &[item_entity_ref],
    );
    assert_eq!(stored_item.as_ref(), Some(stack));
    assert_eq!(Host::int(host.call(ITEM_STACK, "getCount", "()I", &[stored_item])), 17);
    assert_eq!(Host::int(host.call(ITEM_ENTITY, "getPickUpDelay", "()I", &[item_entity_ref])), 0);
    host.call(ITEM_ENTITY, "setDefaultPickUpDelay", "()V", &[item_entity_ref]);
    assert_eq!(Host::int(host.call(ITEM_ENTITY, "getPickUpDelay", "()I", &[item_entity_ref])), 10);
    assert_eq!(Host::int(host.probe.object_prop(item_entity, "pickup_delay")), 10);
    assert_eq!(host.probe.object_prop(item_entity, "level").as_ref(), item_level.as_ref());
    assert_eq!(Host::double(host.probe.object_prop(item_entity, "x")), 12.5);
    assert_eq!(Host::double(host.probe.object_prop(item_entity, "y")), 64.0);
    assert_eq!(Host::double(host.probe.object_prop(item_entity, "z")), -7.25);
    assert_eq!(host.probe.object_prop(item_entity, "item").as_ref(), Some(stack));
}

#[test]
fn commands_registry_and_deferred_register_host_boundaries_are_stateful() {
    let mut host = Host::new();
    host.define_probe();

    // Commands.literal builder chaining returns the same builder instance.
    let literal_text = host.string("spawn");
    let builder = host.call(
        "net/minecraft/commands/Commands",
        "literal",
        "(Ljava/lang/String;)Lcom/mojang/brigadier/builder/LiteralArgumentBuilder;",
        &[literal_text],
    );
    let builder_handle = builder.as_ref().expect("builder handle");
    let child_text = host.string("child");
    let child = host.call(
        "net/minecraft/commands/Commands",
        "literal",
        "(Ljava/lang/String;)Lcom/mojang/brigadier/builder/LiteralArgumentBuilder;",
        &[child_text],
    );
    let child_handle = child.as_ref().expect("child handle");
    let predicate = host.alloc_ref();
    let command = host.alloc_ref();
    let after_requires = host.call(
        LITERAL_BUILDER,
        "requires",
        "(Ljava/util/function/Predicate;)Lcom/mojang/brigadier/builder/LiteralArgumentBuilder;",
        &[builder, predicate],
    );
    assert_eq!(after_requires.as_ref(), Some(builder_handle));
    let after_then = host.call(
        LITERAL_BUILDER,
        "then",
        "(Lcom/mojang/brigadier/builder/ArgumentBuilder;)Lcom/mojang/brigadier/builder/LiteralArgumentBuilder;",
        &[builder, child],
    );
    assert_eq!(after_then.as_ref(), Some(builder_handle));
    let after_executes = host.call(
        LITERAL_BUILDER,
        "executes",
        "(Lcom/mojang/brigadier/Command;)Lcom/mojang/brigadier/builder/LiteralArgumentBuilder;",
        &[builder, command],
    );
    assert_eq!(after_executes.as_ref(), Some(builder_handle));
    // Base ArgumentBuilder descriptors chain through the same builder state.
    let child_after_requires = host.call(
        "com/mojang/brigadier/builder/ArgumentBuilder",
        "requires",
        "(Ljava/util/function/Predicate;)Lcom/mojang/brigadier/builder/ArgumentBuilder;",
        &[child, predicate],
    );
    assert_eq!(child_after_requires.as_ref(), Some(child_handle));
    let got_literal = host.call(
        LITERAL_BUILDER,
        "getLiteral",
        "()Ljava/lang/String;",
        &[builder],
    );
    assert_eq!(host.text(got_literal), "spawn");
    assert_eq!(
        host.call(
            LITERAL_BUILDER,
            "getRequirement",
            "()Ljava/util/function/Predicate;",
            &[builder],
        )
        .as_ref(),
        predicate.as_ref()
    );
    assert_eq!(
        host.call(
            LITERAL_BUILDER,
            "getCommand",
            "()Lcom/mojang/brigadier/Command;",
            &[builder],
        )
        .as_ref(),
        command.as_ref()
    );
    let arguments = host.call(
        LITERAL_BUILDER,
        "getArguments",
        "()Ljava/util/Collection;",
        &[builder],
    );
    assert_eq!(Host::int(host.call("java/util/ArrayList", "size", "()I", &[arguments])), 1);
    let argument_child = host.call(
        "java/util/ArrayList",
        "get",
        "(I)Ljava/lang/Object;",
        &[arguments, JValue::I32(0)],
    );
    assert_eq!(argument_child.as_ref(), Some(child_handle));

    // CommandSourceStack.hasPermission defaults to permission level 4 and
    // supports both permissionLevel injection and withPermission mutation.
    let stack = host.alloc_ref();
    assert_eq!(
        Host::int(host.call(COMMAND_SOURCE, "hasPermission", "(I)Z", &[stack, JValue::I32(3)])),
        1
    );
    assert_eq!(
        Host::int(host.call(COMMAND_SOURCE, "hasPermission", "(I)Z", &[stack, JValue::I32(4)])),
        1
    );
    assert_eq!(
        Host::int(host.call(COMMAND_SOURCE, "hasPermission", "(I)Z", &[stack, JValue::I32(5)])),
        0
    );
    let stack_with_injected = host.alloc_ref();
    let injected_handle = stack_with_injected.as_ref().expect("injected stack handle");
    host.probe.set_object_prop(injected_handle, "permissionLevel", JValue::I32(2));
    assert_eq!(
        Host::int(host.call(COMMAND_SOURCE, "hasPermission", "(I)Z", &[stack_with_injected, JValue::I32(2)])),
        1
    );
    assert_eq!(
        Host::int(host.call(COMMAND_SOURCE, "hasPermission", "(I)Z", &[stack_with_injected, JValue::I32(3)])),
        0
    );
    let stack_after_with = host.call(
        COMMAND_SOURCE,
        "withPermission",
        "(I)Lnet/minecraft/commands/CommandSourceStack;",
        &[stack, JValue::I32(1)],
    );
    assert_eq!(stack_after_with.as_ref(), stack.as_ref());
    assert_eq!(
        Host::int(host.call(COMMAND_SOURCE, "hasPermission", "(I)Z", &[stack, JValue::I32(1)])),
        1
    );
    assert_eq!(
        Host::int(host.call(COMMAND_SOURCE, "hasPermission", "(I)Z", &[stack, JValue::I32(2)])),
        0
    );

    // DeferredRegister.createItems / createBlocks and typed holders.
    let items_namespace = host.string("hosttest");
    let items = host.call(
        DEFERRED_REGISTER,
        "createItems",
        "(Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister$Items;",
        &[items_namespace],
    );
    let items_handle = items.as_ref().expect("items register handle");
    assert_eq!(
        host.text(host.probe.object_prop(items_handle, "namespace")),
        "hosttest"
    );
    assert_eq!(
        host.text(host.probe.object_prop(items_handle, "registry")),
        "minecraft:item"
    );
    let alpha_name = host.string("alpha");
    let alpha = host.call(
        DEFERRED_ITEMS,
        "registerSimpleItem",
        "(Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredItem;",
        &[items, alpha_name],
    );
    assert_eq!(Host::int(host.call(DEFERRED_ITEM, "isBound", "()Z", &[alpha])), 1);
    let alpha_id = host.call(
        DEFERRED_ITEM,
        "getId",
        "()Lnet/minecraft/resources/ResourceLocation;",
        &[alpha],
    );
    assert_eq!(resource_location_text(&mut host, alpha_id), "hosttest:alpha");
    let alpha_key = host.call(
        DEFERRED_ITEM,
        "getKey",
        "()Lnet/minecraft/resources/ResourceKey;",
        &[alpha],
    );
    let alpha_key_location = host.call(
        RESOURCE_KEY,
        "location",
        "()Lnet/minecraft/resources/ResourceLocation;",
        &[alpha_key],
    );
    assert_eq!(resource_location_text(&mut host, alpha_key_location), "hosttest:alpha");
    let alpha_value = host.call(DEFERRED_ITEM, "get", "()Ljava/lang/Object;", &[alpha]);
    assert!(alpha_value.as_ref().is_some());
    let alpha_value_again = host.call(DEFERRED_ITEM, "value", "()Ljava/lang/Object;", &[alpha]);
    assert_eq!(alpha_value_again.as_ref(), alpha_value.as_ref());

    let beta_name = host.string("beta");
    let beta_properties = host.alloc_ref();
    let beta = host.call(
        DEFERRED_ITEMS,
        "registerSimpleItem",
        "(Ljava/lang/String;Lnet/minecraft/world/item/Item$Properties;)Lnet/neoforged/neoforge/registries/DeferredItem;",
        &[items, beta_name, beta_properties],
    );
    let beta_id = host.call(
        DEFERRED_ITEM,
        "getId",
        "()Lnet/minecraft/resources/ResourceLocation;",
        &[beta],
    );
    assert_eq!(resource_location_text(&mut host, beta_id), "hosttest:beta");

    let supplier = host.call(
        "host/BoundaryProbe",
        "supply",
        "()Ljava/util/function/Supplier;",
        &[],
    );
    let gamma_name = host.string("gamma");
    let gamma = host.call(
        DEFERRED_ITEMS,
        "register",
        "(Ljava/lang/String;Ljava/util/function/Supplier;)Lnet/neoforged/neoforge/registries/DeferredItem;",
        &[items, gamma_name, supplier],
    );
    let gamma_handle = gamma.as_ref().expect("gamma holder handle");
    let gamma_value = host.call(DEFERRED_ITEM, "get", "()Ljava/lang/Object;", &[gamma]);
    assert_eq!(host.text(gamma_value), "supplied-value");
    let gamma_value_again = host.call(DEFERRED_ITEM, "get", "()Ljava/lang/Object;", &[gamma]);
    assert_eq!(gamma_value_again.as_ref(), gamma_value.as_ref());

    let block_namespace = host.string("hosttest");
    let blocks = host.call(
        DEFERRED_REGISTER,
        "createBlocks",
        "(Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredRegister$Blocks;",
        &[block_namespace],
    );
    let blocks_handle = blocks.as_ref().expect("blocks register handle");
    assert_eq!(
        host.text(host.probe.object_prop(blocks_handle, "registry")),
        "minecraft:block"
    );
    let block_one_name = host.string("block_one");
    let block_one = host.call(
        DEFERRED_BLOCKS,
        "registerSimpleBlock",
        "(Ljava/lang/String;)Lnet/neoforged/neoforge/registries/DeferredBlock;",
        &[blocks, block_one_name],
    );
    let block_one_handle = block_one.as_ref().expect("block one holder");
    assert_eq!(Host::int(host.call(DEFERRED_BLOCK, "isBound", "()Z", &[block_one])), 1);
    let block_one_id = host.call(
        DEFERRED_BLOCK,
        "getId",
        "()Lnet/minecraft/resources/ResourceLocation;",
        &[block_one],
    );
    assert_eq!(resource_location_text(&mut host, block_one_id), "hosttest:block_one");
    let block_one_value = host.call(DEFERRED_BLOCK, "get", "()Ljava/lang/Object;", &[block_one]);
    assert!(block_one_value.as_ref().is_some());
    let block_one_key = host.call(
        DEFERRED_BLOCK,
        "getKey",
        "()Lnet/minecraft/resources/ResourceKey;",
        &[block_one],
    );
    let block_one_key_location = host.call(
        RESOURCE_KEY,
        "location",
        "()Lnet/minecraft/resources/ResourceLocation;",
        &[block_one_key],
    );
    assert_eq!(
        resource_location_text(&mut host, block_one_key_location),
        "hosttest:block_one"
    );

    let block_two_name = host.string("block_two");
    let block_two_properties = host.alloc_ref();
    let block_two = host.call(
        DEFERRED_BLOCKS,
        "registerSimpleBlock",
        "(Ljava/lang/String;Lnet/minecraft/world/level/block/state/BlockBehaviour$Properties;)Lnet/neoforged/neoforge/registries/DeferredBlock;",
        &[blocks, block_two_name, block_two_properties],
    );
    let block_two_id = host.call(
        DEFERRED_BLOCK,
        "getId",
        "()Lnet/minecraft/resources/ResourceLocation;",
        &[block_two],
    );
    assert_eq!(resource_location_text(&mut host, block_two_id), "hosttest:block_two");
    let block_supplier = host.call(
        "host/BoundaryProbe",
        "supply",
        "()Ljava/util/function/Supplier;",
        &[],
    );
    let block_three_name = host.string("block_three");
    let block_three = host.call(
        DEFERRED_BLOCKS,
        "register",
        "(Ljava/lang/String;Ljava/util/function/Supplier;)Lnet/neoforged/neoforge/registries/DeferredBlock;",
        &[blocks, block_three_name, block_supplier],
    );
    let block_three_value = host.call(DEFERRED_BLOCK, "get", "()Ljava/lang/Object;", &[block_three]);
    assert_eq!(host.text(block_three_value), "supplied-value");

    let item_entries = host.call(
        DEFERRED_ITEMS,
        "getEntries",
        "()Ljava/util/Collection;",
        &[items],
    );
    assert_eq!(Host::int(host.call("java/util/ArrayList", "size", "()I", &[item_entries])), 3);
    let third_item_entry = host.call(
        "java/util/ArrayList",
        "get",
        "(I)Ljava/lang/Object;",
        &[item_entries, JValue::I32(2)],
    );
    assert_eq!(third_item_entry.as_ref(), Some(gamma_handle));
    let block_entries = host.call(
        DEFERRED_BLOCKS,
        "getEntries",
        "()Ljava/util/Collection;",
        &[blocks],
    );
    assert_eq!(Host::int(host.call("java/util/ArrayList", "size", "()I", &[block_entries])), 3);
    let first_block_entry = host.call(
        "java/util/ArrayList",
        "get",
        "(I)Ljava/lang/Object;",
        &[block_entries, JValue::I32(0)],
    );
    assert_eq!(first_block_entry.as_ref(), Some(block_one_handle));

    // RegistryAccess.registryOrThrow returns cached, stateful registries
    // holding the deferred holders at their registered locations.
    let level = host.alloc_ref();
    let access = host.call(
        LEVEL,
        "registryAccess",
        "()Lnet/minecraft/core/RegistryAccess;",
        &[level],
    );
    let access_handle = access.as_ref().expect("registry access handle");
    let access_again = host.call(
        LEVEL,
        "registryAccess",
        "()Lnet/minecraft/core/RegistryAccess;",
        &[level],
    );
    assert_eq!(access_again.as_ref(), Some(access_handle));

    let item_registry_location = new_resource_location(&mut host, "minecraft", "item");
    let item_registry_key = host.call(
        RESOURCE_KEY,
        "createRegistryKey",
        "(Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/resources/ResourceKey;",
        &[item_registry_location],
    );
    let gamma_location = new_resource_location(&mut host, "hosttest", "gamma");
    let gamma_key = host.call(
        RESOURCE_KEY,
        "create",
        "(Lnet/minecraft/resources/ResourceKey;Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/resources/ResourceKey;",
        &[item_registry_key, gamma_location],
    );
    let item_registry = host.call(
        REGISTRY_ACCESS,
        "registryOrThrow",
        "(Lnet/minecraft/resources/ResourceKey;)Lnet/minecraft/core/Registry;",
        &[access, gamma_key],
    );
    let item_registry_handle = item_registry.as_ref().expect("item registry handle");
    let item_registry_again = host.call(
        REGISTRY_ACCESS,
        "registryOrThrow",
        "(Lnet/minecraft/resources/ResourceKey;)Lnet/minecraft/core/Registry;",
        &[access, gamma_key],
    );
    assert_eq!(item_registry_again.as_ref(), Some(item_registry_handle));
    let found_gamma = host.call(
        REGISTRY,
        "get",
        "(Lnet/minecraft/resources/ResourceLocation;)Ljava/lang/Object;",
        &[item_registry, gamma_location],
    );
    assert_eq!(found_gamma.as_ref(), gamma.as_ref());

    let block_registry_location = new_resource_location(&mut host, "minecraft", "block");
    let block_registry_key = host.call(
        RESOURCE_KEY,
        "createRegistryKey",
        "(Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/resources/ResourceKey;",
        &[block_registry_location],
    );
    let block_one_location = new_resource_location(&mut host, "hosttest", "block_one");
    let block_one_key = host.call(
        RESOURCE_KEY,
        "create",
        "(Lnet/minecraft/resources/ResourceKey;Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/resources/ResourceKey;",
        &[block_registry_key, block_one_location],
    );
    let block_registry = host.call(
        REGISTRY_ACCESS,
        "registryOrThrow",
        "(Lnet/minecraft/resources/ResourceKey;)Lnet/minecraft/core/Registry;",
        &[access, block_one_key],
    );
    let found_block_one = host.call(
        REGISTRY,
        "get",
        "(Lnet/minecraft/resources/ResourceLocation;)Ljava/lang/Object;",
        &[block_registry, block_one_location],
    );
    assert_eq!(found_block_one.as_ref(), block_one.as_ref());

    // A brand-new registry is allocated once and cached on the access.
    let biome_registry_location = new_resource_location(&mut host, "minecraft", "biome");
    let biome_registry_key = host.call(
        RESOURCE_KEY,
        "createRegistryKey",
        "(Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/resources/ResourceKey;",
        &[biome_registry_location],
    );
    let biome_location = new_resource_location(&mut host, "hosttest", "plains");
    let biome_key = host.call(
        RESOURCE_KEY,
        "create",
        "(Lnet/minecraft/resources/ResourceKey;Lnet/minecraft/resources/ResourceLocation;)Lnet/minecraft/resources/ResourceKey;",
        &[biome_registry_key, biome_location],
    );
    let biome_registry = host.call(
        REGISTRY_ACCESS,
        "registryOrThrow",
        "(Lnet/minecraft/resources/ResourceKey;)Lnet/minecraft/core/Registry;",
        &[access, biome_key],
    );
    let biome_registry_handle = biome_registry.as_ref().expect("biome registry handle");
    let biome_registry_again = host.call(
        REGISTRY_ACCESS,
        "registryOrThrow",
        "(Lnet/minecraft/resources/ResourceKey;)Lnet/minecraft/core/Registry;",
        &[access, biome_key],
    );
    assert_eq!(biome_registry_again.as_ref(), Some(biome_registry_handle));
    let absent_location = new_resource_location(&mut host, "hosttest", "absent");
    let absent = host.call(
        REGISTRY,
        "get",
        "(Lnet/minecraft/resources/ResourceLocation;)Ljava/lang/Object;",
        &[biome_registry, absent_location],
    );
    assert_eq!(absent, JValue::Null);
}

#[test]
fn server_and_loader_lifecycle_host_boundaries_are_stateful() {
    let mut host = Host::new();
    host.define_probe();

    // MinecraftServer.getPlayerList returns one stateful PlayerList.
    let server = host.alloc_ref();
    let player_list = host.call(
        SERVER,
        "getPlayerList",
        "()Lnet/minecraft/server/players/PlayerList;",
        &[server],
    );
    let player_list_handle = player_list.as_ref().expect("player list handle");
    let player_list_again = host.call(
        SERVER,
        "getPlayerList",
        "()Lnet/minecraft/server/players/PlayerList;",
        &[server],
    );
    assert_eq!(player_list_again.as_ref(), Some(player_list_handle));
    let players = host.call(
        PLAYER_LIST,
        "getPlayers",
        "()Ljava/util/List;",
        &[player_list],
    );
    assert_eq!(Host::int(host.call(PLAYER_LIST, "getPlayerCount", "()I", &[player_list])), 0);
    let player = host.alloc_ref();
    assert_eq!(
        Host::int(host.call("java/util/ArrayList", "add", "(Ljava/lang/Object;)Z", &[players, player])),
        1
    );
    assert_eq!(Host::int(host.call(PLAYER_LIST, "getPlayerCount", "()I", &[player_list])), 1);
    let players_again = host.call(
        PLAYER_LIST,
        "getPlayers",
        "()Ljava/util/List;",
        &[player_list],
    );
    assert_eq!(players_again.as_ref(), players.as_ref());
    let stored_player = host.call(
        "java/util/ArrayList",
        "get",
        "(I)Ljava/lang/Object;",
        &[players_again, JValue::I32(0)],
    );
    assert_eq!(stored_player.as_ref(), player.as_ref());

    // FML lifecycle enqueueWork executes real Runnable bytecode lambdas
    // and returns a completed future.
    let common_event = host.alloc_ref();
    let client_event = host.alloc_ref();
    let level_a = host.alloc_ref();
    let level_b = host.alloc_ref();
    let level_c = host.alloc_ref();
    let common_future = host.call(
        "host/BoundaryProbe",
        "enqueueCommon",
        "(Ljava/lang/Object;Lnet/minecraft/world/level/Level;)Ljava/util/concurrent/CompletableFuture;",
        &[common_event, level_a],
    );
    assert!(common_future.as_ref().is_some());
    assert_eq!(Host::int(host.call(COMPLETABLE_FUTURE, "isDone", "()Z", &[common_future])), 1);
    assert_eq!(
        Host::int(host.call(COMPLETABLE_FUTURE, "isCompletedExceptionally", "()Z", &[common_future])),
        0
    );
    assert_eq!(Host::int(host.call(COMPLETABLE_FUTURE, "isCancelled", "()Z", &[common_future])), 0);
    assert_eq!(host.call(COMPLETABLE_FUTURE, "join", "()Ljava/lang/Object;", &[common_future]), JValue::Null);
    assert_eq!(Host::long(host.call(LEVEL, "getDayTime", "()J", &[level_a])), 77);
    let common_event_handle = common_event.as_ref().expect("common event handle");
    assert_eq!(Host::int(host.probe.object_prop(common_event_handle, "work_items")), 1);

    let second_future = host.call(
        "host/BoundaryProbe",
        "enqueueCommon",
        "(Ljava/lang/Object;Lnet/minecraft/world/level/Level;)Ljava/util/concurrent/CompletableFuture;",
        &[common_event, level_b],
    );
    assert_eq!(Host::int(host.call(COMPLETABLE_FUTURE, "isDone", "()Z", &[second_future])), 1);
    assert_eq!(Host::long(host.call(LEVEL, "getDayTime", "()J", &[level_b])), 77);
    assert_eq!(Host::int(host.probe.object_prop(common_event_handle, "work_items")), 2);

    let client_future = host.call(
        "host/BoundaryProbe",
        "enqueueClient",
        "(Ljava/lang/Object;Lnet/minecraft/world/level/Level;)Ljava/util/concurrent/CompletableFuture;",
        &[client_event, level_c],
    );
    assert_eq!(Host::int(host.call(COMPLETABLE_FUTURE, "isDone", "()Z", &[client_future])), 1);
    assert_eq!(Host::long(host.call(LEVEL, "getDayTime", "()J", &[level_c])), 77);
    let client_event_handle = client_event.as_ref().expect("client event handle");
    assert_eq!(Host::int(host.probe.object_prop(client_event_handle, "work_items")), 1);

    // CompletableFuture completedFuture state and join/get outputs.
    let marker = host.string("done");
    let completed = host.call(
        COMPLETABLE_FUTURE,
        "completedFuture",
        "(Ljava/lang/Object;)Ljava/util/concurrent/CompletableFuture;",
        &[marker],
    );
    assert_eq!(Host::int(host.call(COMPLETABLE_FUTURE, "isDone", "()Z", &[completed])), 1);
    let joined = host.call(COMPLETABLE_FUTURE, "join", "()Ljava/lang/Object;", &[completed]);
    assert_eq!(joined.as_ref(), marker.as_ref());
    let got = host.call(COMPLETABLE_FUTURE, "get", "()Ljava/lang/Object;", &[completed]);
    assert_eq!(got.as_ref(), marker.as_ref());
    let replacement = host.string("replacement");
    let completed_again = host.call(
        COMPLETABLE_FUTURE,
        "complete",
        "(Ljava/lang/Object;)Z",
        &[completed, replacement],
    );
    assert_eq!(Host::int(completed_again), 0);
    let joined_after = host.call(COMPLETABLE_FUTURE, "join", "()Ljava/lang/Object;", &[completed]);
    assert_eq!(joined_after.as_ref(), marker.as_ref());
}

#[test]
fn stream_codec_host_boundaries_round_trip_all_arities() {
    let mut host = Host::new();
    host.define_probe();
    let var_int = host.static_field(
        "net/minecraft/network/codec/ByteBufCodecs",
        "VAR_INT",
        "Lnet/minecraft/network/codec/StreamCodec;",
    );

    // StreamCodec.composite for every field arity 1..=6.
    for arity in 1..=6_usize {
        let mut args = Vec::new();
        for index in 1..=arity {
            let getter = host.call(
                "host/BoundaryProbe",
                &format!("getter{index}"),
                "()Ljava/util/function/Function;",
                &[],
            );
            args.push(var_int);
            args.push(getter);
        }
        let ctor = host.call(
            "host/BoundaryProbe",
            &format!("ctor{arity}"),
            &ctor_interface_desc(arity),
            &[],
        );
        args.push(ctor);
        let composite = host.call(
            STREAM_CODEC,
            "composite",
            &composite_desc(arity),
            &args,
        );
        for base in [1_i64, 5_i64] {
            let buf = new_byte_buf(&mut host);
            let value = JValue::I32(base as i32);
            host.call(
                STREAM_CODEC,
                "encode",
                "(Ljava/lang/Object;Ljava/lang/Object;)V",
                &[composite, buf, value],
            );
            let decoded = host.call(
                STREAM_CODEC,
                "decode",
                "(Ljava/lang/Object;)Ljava/lang/Object;",
                &[composite, buf],
            );
            let expected: i64 = (1..=arity as i64).map(|i| i * (base + i)).sum();
            assert_eq!(
                i64::from(Host::int(decoded)),
                expected,
                "arity {arity} base {base}"
            );
        }
    }

    // StreamCodec.of(StreamEncoder, StreamDecoder) exact descriptor with
    // real encoder/decoder bytecode lambdas.
    let encoder = host.call(
        "host/BoundaryProbe",
        "encoder",
        "()Lnet/minecraft/network/codec/StreamEncoder;",
        &[],
    );
    let decoder = host.call(
        "host/BoundaryProbe",
        "decoder",
        "()Lnet/minecraft/network/codec/StreamDecoder;",
        &[],
    );
    let stream_codec = host.call(
        STREAM_CODEC,
        "of",
        "(Lnet/minecraft/network/codec/StreamEncoder;Lnet/minecraft/network/codec/StreamDecoder;)Lnet/minecraft/network/codec/StreamCodec;",
        &[encoder, decoder],
    );
    for value in [123_i32, -456_i32] {
        let buf = new_byte_buf(&mut host);
        let encoded_value = JValue::I32(value);
        host.call(
            STREAM_CODEC,
            "encode",
            "(Ljava/lang/Object;Ljava/lang/Object;)V",
            &[stream_codec, buf, encoded_value],
        );
        let decoded = host.call(
            STREAM_CODEC,
            "decode",
            "(Ljava/lang/Object;)Ljava/lang/Object;",
            &[stream_codec, buf],
        );
        assert_eq!(Host::int(decoded), value);
    }
}

#[test]
fn wave2_host_boundary_bridges_are_stateful() {
    let mut host = Host::new();
    host.define_probe();

    // IPayloadContext.enqueueWork runs real Runnable lambdas and returns a
    // completed future while mutating host-level work counters.
    let context = host.alloc_ref();
    let context_handle = context.as_ref().expect("context handle");
    let level_a = host.alloc_ref();
    let level_b = host.alloc_ref();
    let runnable_a = host.call(
        "host/BoundaryProbe",
        "runnable",
        "(Lnet/minecraft/world/level/Level;)Ljava/lang/Runnable;",
        &[level_a],
    );
    let future_a = host.call(
        "net/neoforged/neoforge/network/handling/IPayloadContext",
        "enqueueWork",
        "(Ljava/lang/Runnable;)Ljava/util/concurrent/CompletableFuture;",
        &[context, runnable_a],
    );
    assert!(future_a.as_ref().is_some());
    assert_eq!(
        Host::int(host.call(COMPLETABLE_FUTURE, "isDone", "()Z", &[future_a])),
        1
    );
    assert_eq!(
        host.call(COMPLETABLE_FUTURE, "join", "()Ljava/lang/Object;", &[future_a]),
        JValue::Null
    );
    assert_eq!(
        Host::long(host.call(LEVEL, "getDayTime", "()J", &[level_a])),
        77
    );
    assert_eq!(
        Host::int(host.probe.object_prop(context_handle, "work_items")),
        1
    );
    let runnable_b = host.call(
        "host/BoundaryProbe",
        "runnable",
        "(Lnet/minecraft/world/level/Level;)Ljava/lang/Runnable;",
        &[level_b],
    );
    let future_b = host.call(
        "net/neoforged/neoforge/network/handling/IPayloadContext",
        "enqueueWork",
        "(Ljava/lang/Runnable;)Ljava/util/concurrent/CompletableFuture;",
        &[context, runnable_b],
    );
    assert_eq!(
        Host::int(host.call(COMPLETABLE_FUTURE, "isDone", "()Z", &[future_b])),
        1
    );
    assert_eq!(
        Host::long(host.call(LEVEL, "getDayTime", "()J", &[level_b])),
        77
    );
    assert_eq!(
        Host::int(host.probe.object_prop(context_handle, "work_items")),
        2
    );

    // Entity.getType returns a stable stateful EntityType stored on entity.
    let entity = host.alloc_ref();
    let entity_handle = entity.as_ref().expect("entity handle");
    let entity_type = host.call(
        "net/minecraft/world/entity/Entity",
        "getType",
        "()Lnet/minecraft/world/entity/EntityType;",
        &[entity],
    );
    let entity_type_handle = entity_type.as_ref().expect("entity type handle");
    assert_eq!(
        host.probe.object_prop(entity_handle, "entityType").as_ref(),
        Some(entity_type_handle)
    );
    let entity_type_again = host.call(
        "net/minecraft/world/entity/Entity",
        "getType",
        "()Lnet/minecraft/world/entity/EntityType;",
        &[entity],
    );
    assert_eq!(entity_type_again.as_ref(), Some(entity_type_handle));
    let other_entity = host.alloc_ref();
    let other_type = host.call(
        "net/minecraft/world/entity/Entity",
        "getType",
        "()Lnet/minecraft/world/entity/EntityType;",
        &[other_entity],
    );
    assert_ne!(other_type.as_ref(), entity_type.as_ref());
    let injected = host.alloc_ref();
    let injected_entity = host.alloc_ref();
    host.probe
        .set_object_prop(injected_entity.as_ref().expect("injected entity"), "entityType", injected);
    let returned = host.call(
        "net/minecraft/world/entity/Entity",
        "getType",
        "()Lnet/minecraft/world/entity/EntityType;",
        &[injected_entity],
    );
    assert_eq!(returned.as_ref(), injected.as_ref());

    // StreamCodec.apply returns a derived stateful wrapper that round-trips.
    let base = host.static_field(
        "net/minecraft/network/codec/ByteBufCodecs",
        "VAR_INT",
        "Lnet/minecraft/network/codec/StreamCodec;",
    );
    let operation = host.alloc_ref();
    let derived = host.call(
        STREAM_CODEC,
        "apply",
        "(Lnet/minecraft/network/codec/StreamCodec$CodecOperation;)Lnet/minecraft/network/codec/StreamCodec;",
        &[base, operation],
    );
    let derived_handle = derived.as_ref().expect("derived codec handle");
    assert_ne!(derived.as_ref(), base.as_ref());
    assert_eq!(
        host.probe.object_prop(derived_handle, "base_codec").as_ref(),
        base.as_ref()
    );
    assert_eq!(
        host.probe.object_prop(derived_handle, "operation").as_ref(),
        operation.as_ref()
    );
    let buf = new_byte_buf(&mut host);
    host.call(
        STREAM_CODEC,
        "encode",
        "(Ljava/lang/Object;Ljava/lang/Object;)V",
        &[derived, buf, JValue::I32(777)],
    );
    let decoded = host.call(
        STREAM_CODEC,
        "decode",
        "(Ljava/lang/Object;)Ljava/lang/Object;",
        &[derived, buf],
    );
    assert_eq!(Host::int(decoded), 777);
    let derived_again = host.call(
        STREAM_CODEC,
        "apply",
        "(Lnet/minecraft/network/codec/StreamCodec$CodecOperation;)Lnet/minecraft/network/codec/StreamCodec;",
        &[base, operation],
    );
    assert_ne!(derived_again.as_ref(), derived.as_ref());

    // Class.isInstance follows runtime class and interface hierarchy; Class
    // desiredAssertionStatus is false.
    let list_class = host.class_object("java/util/List");
    let string_class = host.class_object("java/lang/String");
    let object_class = host.class_object("java/lang/Object");
    let char_sequence_class = host.class_object("java/lang/CharSequence");
    let array_list = host.alloc_ref();
    host.call("java/util/ArrayList", "<init>", "()V", &[array_list]);
    assert_eq!(
        Host::int(host.call(
            "java/lang/Class",
            "isInstance",
            "(Ljava/lang/Object;)Z",
            &[list_class, array_list],
        )),
        1
    );
    assert_eq!(
        Host::int(host.call(
            "java/lang/Class",
            "isInstance",
            "(Ljava/lang/Object;)Z",
            &[string_class, array_list],
        )),
        0
    );
    assert_eq!(
        Host::int(host.call(
            "java/lang/Class",
            "isInstance",
            "(Ljava/lang/Object;)Z",
            &[object_class, array_list],
        )),
        1
    );
    assert_eq!(
        Host::int(host.call(
            "java/lang/Class",
            "isInstance",
            "(Ljava/lang/Object;)Z",
            &[list_class, JValue::Null],
        )),
        0
    );
    let text_value = host.string("hello");
    assert_eq!(
        Host::int(host.call(
            "java/lang/Class",
            "isInstance",
            "(Ljava/lang/Object;)Z",
            &[string_class, text_value],
        )),
        1
    );
    assert_eq!(
        Host::int(host.call(
            "java/lang/Class",
            "isInstance",
            "(Ljava/lang/Object;)Z",
            &[char_sequence_class, text_value],
        )),
        1
    );
    assert_eq!(
        Host::int(host.call(
            "java/lang/Class",
            "desiredAssertionStatus",
            "()Z",
            &[list_class],
        )),
        0
    );
}

#[test]
fn wave2_commands_feedback_and_level_reader_are_stateful() {
    let mut host = Host::new();
    host.define_probe();

    // RegisterCommandsEvent.getDispatcher caches stateful dispatcher;
    // CommandDispatcher.register records command names and nodes.
    let event = host.alloc_ref();
    let event_handle = event.as_ref().expect("event handle");
    let dispatcher = host.call(
        "net/neoforged/neoforge/event/RegisterCommandsEvent",
        "getDispatcher",
        "()Lcom/mojang/brigadier/CommandDispatcher;",
        &[event],
    );
    let dispatcher_handle = dispatcher.as_ref().expect("dispatcher handle");
    let dispatcher_again = host.call(
        "net/neoforged/neoforge/event/RegisterCommandsEvent",
        "getDispatcher",
        "()Lcom/mojang/brigadier/CommandDispatcher;",
        &[event],
    );
    assert_eq!(dispatcher_again.as_ref(), Some(dispatcher_handle));
    assert_eq!(
        host.probe.object_prop(event_handle, "dispatcher").as_ref(),
        Some(dispatcher_handle)
    );
    let alpha_text = host.string("alpha");
    let beta_text = host.string("beta");
    let alpha_builder = host.call(
        "net/minecraft/commands/Commands",
        "literal",
        "(Ljava/lang/String;)Lcom/mojang/brigadier/builder/LiteralArgumentBuilder;",
        &[alpha_text],
    );
    let beta_builder = host.call(
        "net/minecraft/commands/Commands",
        "literal",
        "(Ljava/lang/String;)Lcom/mojang/brigadier/builder/LiteralArgumentBuilder;",
        &[beta_text],
    );
    let command = host.alloc_ref();
    let after_executes = host.call(
        LITERAL_BUILDER,
        "executes",
        "(Lcom/mojang/brigadier/Command;)Lcom/mojang/brigadier/builder/LiteralArgumentBuilder;",
        &[alpha_builder, command],
    );
    assert!(after_executes.as_ref().is_some());
    let alpha_node = host.call(
        "com/mojang/brigadier/CommandDispatcher",
        "register",
        "(Lcom/mojang/brigadier/builder/LiteralArgumentBuilder;)Lcom/mojang/brigadier/tree/LiteralCommandNode;",
        &[dispatcher, alpha_builder],
    );
    assert!(alpha_node.as_ref().is_some());
    let node_name = host.call(
        "com/mojang/brigadier/tree/LiteralCommandNode",
        "getName",
        "()Ljava/lang/String;",
        &[alpha_node],
    );
    assert_eq!(host.text(node_name), "alpha");
    let node_command = host.call(
        "com/mojang/brigadier/tree/LiteralCommandNode",
        "getCommand",
        "()Lcom/mojang/brigadier/Command;",
        &[alpha_node],
    );
    assert_eq!(node_command.as_ref(), command.as_ref());
    let beta_node = host.call(
        "com/mojang/brigadier/CommandDispatcher",
        "register",
        "(Lcom/mojang/brigadier/builder/LiteralArgumentBuilder;)Lcom/mojang/brigadier/tree/LiteralCommandNode;",
        &[dispatcher, beta_builder],
    );
    assert!(beta_node.as_ref().is_some());
    assert_eq!(
        Host::int(host.probe.object_prop(dispatcher_handle, "command_count")),
        2
    );
    let commands = host.probe.object_prop(dispatcher_handle, "commands");
    assert_eq!(
        Host::int(host.call("java/util/ArrayList", "size", "()I", &[commands])),
        2
    );
    let first_command = host.call(
        "java/util/ArrayList",
        "get",
        "(I)Ljava/lang/Object;",
        &[commands, JValue::I32(0)],
    );
    let second_command = host.call(
        "java/util/ArrayList",
        "get",
        "(I)Ljava/lang/Object;",
        &[commands, JValue::I32(1)],
    );
    assert_eq!(host.text(first_command), "alpha");
    assert_eq!(host.text(second_command), "beta");
    assert_eq!(
        host.probe
            .object_prop(dispatcher_handle, "registered_commands")
            .as_ref(),
        commands.as_ref()
    );

    // CommandSourceStack feedback records success supplier output and failure
    // components with counts.
    let stack = host.alloc_ref();
    let stack_handle = stack.as_ref().expect("stack handle");
    let supplier = host.call(
        "host/BoundaryProbe",
        "supply",
        "()Ljava/util/function/Supplier;",
        &[],
    );
    host.call(
        COMMAND_SOURCE,
        "sendSuccess",
        "(Ljava/util/function/Supplier;Z)V",
        &[stack, supplier, JValue::I32(1)],
    );
    assert_eq!(
        host.text(host.probe.object_prop(stack_handle, "feedback")),
        "supplied-value"
    );
    assert_eq!(
        host.text(host.probe.object_prop(stack_handle, "last_feedback")),
        "supplied-value"
    );
    assert_eq!(
        Host::int(host.probe.object_prop(stack_handle, "last_broadcast")),
        1
    );
    assert_eq!(
        Host::int(host.probe.object_prop(stack_handle, "success_count")),
        1
    );
    host.call(
        COMMAND_SOURCE,
        "sendSuccess",
        "(Ljava/util/function/Supplier;Z)V",
        &[stack, supplier, JValue::I32(0)],
    );
    assert_eq!(
        Host::int(host.probe.object_prop(stack_handle, "last_broadcast")),
        0
    );
    assert_eq!(
        Host::int(host.probe.object_prop(stack_handle, "success_count")),
        2
    );
    let failure_text = host.string("failed here");
    let component = host.call(
        "net/minecraft/network/chat/Component",
        "literal",
        "(Ljava/lang/String;)Lnet/minecraft/network/chat/MutableComponent;",
        &[failure_text],
    );
    host.call(
        COMMAND_SOURCE,
        "sendFailure",
        "(Lnet/minecraft/network/chat/Component;)V",
        &[stack, component],
    );
    assert_eq!(
        host.probe.object_prop(stack_handle, "feedback").as_ref(),
        component.as_ref()
    );
    assert_eq!(
        host.probe.object_prop(stack_handle, "last_failure").as_ref(),
        component.as_ref()
    );
    assert_eq!(
        Host::int(host.probe.object_prop(stack_handle, "failure_count")),
        1
    );
    assert_eq!(
        Host::int(host.probe.object_prop(stack_handle, "feedback_count")),
        3
    );

    // LevelReader and BlockGetter getBlockState share Level block state.
    let level = host.alloc_ref();
    let pos = new_block_pos(&mut host, 7, -2, 11);
    let state_a = new_block_state(&mut host);
    let state_b = new_block_state(&mut host);
    host.call(
        LEVEL,
        "setBlockAndUpdate",
        "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;)Z",
        &[level, pos, state_a],
    );
    let reader_state = host.call(
        "net/minecraft/world/level/LevelReader",
        "getBlockState",
        "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/state/BlockState;",
        &[level, pos],
    );
    assert_eq!(reader_state.as_ref(), state_a.as_ref());
    let getter_state = host.call(
        "net/minecraft/world/level/BlockGetter",
        "getBlockState",
        "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/state/BlockState;",
        &[level, pos],
    );
    assert_eq!(getter_state.as_ref(), state_a.as_ref());
    let missing_pos = new_block_pos(&mut host, 0, 0, 0);
    let air_state = host.call(
        "net/minecraft/world/level/LevelReader",
        "getBlockState",
        "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/state/BlockState;",
        &[level, missing_pos],
    );
    assert!(air_state.as_ref().is_some());
    assert_ne!(air_state.as_ref(), state_a.as_ref());
    host.call(
        LEVEL,
        "setBlockAndUpdate",
        "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;)Z",
        &[level, pos, state_b],
    );
    let updated_state = host.call(
        "net/minecraft/world/level/LevelReader",
        "getBlockState",
        "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/state/BlockState;",
        &[level, pos],
    );
    assert_eq!(updated_state.as_ref(), state_b.as_ref());
}

#[test]
fn wave2_core_jdk_collections_and_formatting_are_stateful() {
    let mut host = Host::new();

    // ArrayList(Collection) copies elements without aliasing the source.
    let source = host.alloc_ref();
    host.call("java/util/ArrayList", "<init>", "()V", &[source]);
    let item_x = host.string("x");
    let item_y = host.string("y");
    let item_z = host.string("z");
    assert_eq!(
        Host::int(host.call(
            "java/util/ArrayList",
            "add",
            "(Ljava/lang/Object;)Z",
            &[source, item_x],
        )),
        1
    );
    assert_eq!(
        Host::int(host.call(
            "java/util/ArrayList",
            "add",
            "(Ljava/lang/Object;)Z",
            &[source, item_y],
        )),
        1
    );
    let copied = host.alloc_ref();
    host.call(
        "java/util/ArrayList",
        "<init>",
        "(Ljava/util/Collection;)V",
        &[copied, source],
    );
    assert_eq!(
        Host::int(host.call("java/util/ArrayList", "size", "()I", &[copied])),
        2
    );
    let copied_first = host.call(
        "java/util/ArrayList",
        "get",
        "(I)Ljava/lang/Object;",
        &[copied, JValue::I32(0)],
    );
    let copied_second = host.call(
        "java/util/ArrayList",
        "get",
        "(I)Ljava/lang/Object;",
        &[copied, JValue::I32(1)],
    );
    assert_eq!(host.text(copied_first), "x");
    assert_eq!(host.text(copied_second), "y");
    host.call(
        "java/util/ArrayList",
        "add",
        "(Ljava/lang/Object;)Z",
        &[source, item_z],
    );
    assert_eq!(
        Host::int(host.call("java/util/ArrayList", "size", "()I", &[source])),
        3
    );
    assert_eq!(
        Host::int(host.call("java/util/ArrayList", "size", "()I", &[copied])),
        2
    );

    // String.format handles %s/%d/%f/%05d/%%, both overloads.
    let label = host.string("answer");
    let format_text = host.string("%s=%d|%05d|%.2f|%%");
    let format_args = host.object_array(&[
        label,
        JValue::I32(42),
        JValue::I32(7),
        JValue::F64(1.23456),
    ]);
    let formatted = host.call(
        "java/lang/String",
        "format",
        "(Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/String;",
        &[format_text, format_args],
    );
    assert_eq!(host.text(formatted), "answer=42|00007|1.23|%");
    let locale = host.alloc_ref();
    let locale_format = host.string("%s:%d");
    let locale_arg = host.string("x");
    let locale_args = host.object_array(&[locale_arg, JValue::I32(9)]);
    let formatted_locale = host.call(
        "java/lang/String",
        "format",
        "(Ljava/util/Locale;Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/String;",
        &[locale, locale_format, locale_args],
    );
    assert_eq!(host.text(formatted_locale), "x:9");

    // String case folding with explicit Locale.
    let mixed = host.string("MiXeD");
    let lower = host.call(
        "java/lang/String",
        "toLowerCase",
        "(Ljava/util/Locale;)Ljava/lang/String;",
        &[mixed, locale],
    );
    let upper = host.call(
        "java/lang/String",
        "toUpperCase",
        "(Ljava/util/Locale;)Ljava/lang/String;",
        &[mixed, locale],
    );
    assert_eq!(host.text(lower), "mixed");
    assert_eq!(host.text(upper), "MIXED");

    // Set.of all overloads deduplicate equal elements.
    let set_a = host.string("a");
    let set_b = host.string("b");
    let set_empty = host.call("java/util/Set", "of", "()Ljava/util/Set;", &[]);
    assert_eq!(
        Host::int(host.call("java/util/Set", "size", "()I", &[set_empty])),
        0
    );
    let set_one = host.call(
        "java/util/Set",
        "of",
        "(Ljava/lang/Object;)Ljava/util/Set;",
        &[set_a],
    );
    assert_eq!(
        Host::int(host.call("java/util/Set", "size", "()I", &[set_one])),
        1
    );
    let set_two = host.call(
        "java/util/Set",
        "of",
        "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/util/Set;",
        &[set_a, set_b],
    );
    assert_eq!(
        Host::int(host.call("java/util/Set", "size", "()I", &[set_two])),
        2
    );
    let set_three = host.call(
        "java/util/Set",
        "of",
        "(Ljava/lang/Object;Ljava/lang/Object;Ljava/lang/Object;)Ljava/util/Set;",
        &[set_a, set_b, set_a],
    );
    assert_eq!(
        Host::int(host.call("java/util/Set", "size", "()I", &[set_three])),
        2
    );
    let dup_array = host.object_array(&[set_a, set_a, set_b]);
    let set_varargs = host.call(
        "java/util/Set",
        "of",
        "([Ljava/lang/Object;)Ljava/util/Set;",
        &[dup_array],
    );
    assert_eq!(
        Host::int(host.call("java/util/Set", "size", "()I", &[set_varargs])),
        2
    );
    assert_eq!(
        Host::int(host.call(
            "java/util/Set",
            "contains",
            "(Ljava/lang/Object;)Z",
            &[set_varargs, set_a],
        )),
        1
    );
    assert_eq!(
        Host::int(host.call(
            "java/util/Set",
            "contains",
            "(Ljava/lang/Object;)Z",
            &[set_varargs, set_b],
        )),
        1
    );

    // List.remove(Object) and List.set(int, Object) mutate list state.
    let list = host.alloc_ref();
    host.call("java/util/ArrayList", "<init>", "()V", &[list]);
    let list_a = host.string("a");
    let list_b = host.string("b");
    let list_c = host.string("c");
    for value in [list_a, list_b, list_c] {
        host.call(
            "java/util/List",
            "add",
            "(Ljava/lang/Object;)Z",
            &[list, value],
        );
    }
    let removed = host.call(
        "java/util/List",
        "remove",
        "(Ljava/lang/Object;)Z",
        &[list, list_b],
    );
    assert_eq!(Host::int(removed), 1);
    assert_eq!(Host::int(host.call("java/util/List", "size", "()I", &[list])), 2);
    let after_remove = host.call(
        "java/util/List",
        "get",
        "(I)Ljava/lang/Object;",
        &[list, JValue::I32(1)],
    );
    assert_eq!(host.text(after_remove), "c");
    let missing = host.string("missing");
    let missing_removed = host.call(
        "java/util/List",
        "remove",
        "(Ljava/lang/Object;)Z",
        &[list, missing],
    );
    assert_eq!(Host::int(missing_removed), 0);
    assert_eq!(Host::int(host.call("java/util/List", "size", "()I", &[list])), 2);
    let old = host.call(
        "java/util/List",
        "set",
        "(ILjava/lang/Object;)Ljava/lang/Object;",
        &[list, JValue::I32(0), item_z],
    );
    assert_eq!(host.text(old), "a");
    let replaced = host.call(
        "java/util/List",
        "get",
        "(I)Ljava/lang/Object;",
        &[list, JValue::I32(0)],
    );
    assert_eq!(host.text(replaced), "z");
    assert_eq!(
        Host::int(host.call("java/util/List", "size", "()I", &[list])),
        2
    );

    // Iterator.remove deletes from both iterator snapshot and backing list.
    let iter_list = host.alloc_ref();
    host.call("java/util/ArrayList", "<init>", "()V", &[iter_list]);
    let p = host.string("p");
    let q = host.string("q");
    let r = host.string("r");
    for value in [p, q, r] {
        host.call(
            "java/util/List",
            "add",
            "(Ljava/lang/Object;)Z",
            &[iter_list, value],
        );
    }
    let iterator = host.call(
        "java/util/List",
        "iterator",
        "()Ljava/util/Iterator;",
        &[iter_list],
    );
    let iterator_handle = iterator.as_ref().expect("iterator handle");
    let first = host.call("java/util/Iterator", "next", "()Ljava/lang/Object;", &[iterator]);
    let second = host.call("java/util/Iterator", "next", "()Ljava/lang/Object;", &[iterator]);
    assert_eq!(first.as_ref(), p.as_ref());
    assert_eq!(second.as_ref(), q.as_ref());
    host.call("java/util/Iterator", "remove", "()V", &[iterator]);
    assert_eq!(
        Host::int(host.probe.object_prop(iterator_handle, "removed_count")),
        1
    );
    assert_eq!(
        Host::int(host.call("java/util/List", "size", "()I", &[iter_list])),
        2
    );
    let after_p = host.call(
        "java/util/List",
        "get",
        "(I)Ljava/lang/Object;",
        &[iter_list, JValue::I32(0)],
    );
    let after_q = host.call(
        "java/util/List",
        "get",
        "(I)Ljava/lang/Object;",
        &[iter_list, JValue::I32(1)],
    );
    assert_eq!(host.text(after_p), "p");
    assert_eq!(host.text(after_q), "r");
    let third = host.call("java/util/Iterator", "next", "()Ljava/lang/Object;", &[iterator]);
    assert_eq!(third.as_ref(), r.as_ref());
    assert_eq!(
        Host::int(host.call("java/util/Iterator", "hasNext", "()Z", &[iterator])),
        0
    );
}

#[test]
fn wave2_core_jdk_exceptions_functions_and_random_are_stateful() {
    let mut host = Host::new();
    host.define_probe();

    // MatchException(String, Throwable), AssertionError(), AssertionError(Object),
    // RuntimeException(Throwable) all retain message and cause state.
    let root = host.alloc_ref();
    let root_message = host.string("root");
    host.call(
        "java/lang/RuntimeException",
        "<init>",
        "(Ljava/lang/String;)V",
        &[root, root_message],
    );
    let match_error = host.alloc_ref();
    let mismatch = host.string("mismatch");
    host.call(
        "java/lang/MatchException",
        "<init>",
        "(Ljava/lang/String;Ljava/lang/Throwable;)V",
        &[match_error, mismatch, root],
    );
    let match_message = host.call(
        "java/lang/MatchException",
        "getMessage",
        "()Ljava/lang/String;",
        &[match_error],
    );
    assert_eq!(host.text(match_message), "mismatch");
    let match_cause = host.call(
        "java/lang/MatchException",
        "getCause",
        "()Ljava/lang/Throwable;",
        &[match_error],
    );
    assert_eq!(match_cause.as_ref(), root.as_ref());

    let assertion_empty = host.alloc_ref();
    host.call(
        "java/lang/AssertionError",
        "<init>",
        "()V",
        &[assertion_empty],
    );
    let empty_message = host.call(
        "java/lang/AssertionError",
        "getMessage",
        "()Ljava/lang/String;",
        &[assertion_empty],
    );
    assert_eq!(host.text(empty_message), "");
    let assertion_detail = host.alloc_ref();
    let detail = host.string("bad detail");
    host.call(
        "java/lang/AssertionError",
        "<init>",
        "(Ljava/lang/Object;)V",
        &[assertion_detail, detail],
    );
    let detail_message = host.call(
        "java/lang/AssertionError",
        "getMessage",
        "()Ljava/lang/String;",
        &[assertion_detail],
    );
    assert_eq!(host.text(detail_message), "bad detail");
    let wrapped = host.alloc_ref();
    host.call(
        "java/lang/RuntimeException",
        "<init>",
        "(Ljava/lang/Throwable;)V",
        &[wrapped, root],
    );
    let wrapped_message = host.call(
        "java/lang/RuntimeException",
        "getMessage",
        "()Ljava/lang/String;",
        &[wrapped],
    );
    assert_eq!(host.text(wrapped_message), "java.lang.RuntimeException: root");
    assert_eq!(
        host.call(
            "java/lang/RuntimeException",
            "getCause",
            "()Ljava/lang/Throwable;",
            &[wrapped],
        )
        .as_ref(),
        root.as_ref()
    );

    // Throwable.addSuppressed/getSuppressed preserve ordered suppressed list.
    let suppressed_a = host.alloc_ref();
    let suppressed_b = host.alloc_ref();
    host.call(
        "java/lang/Throwable",
        "addSuppressed",
        "(Ljava/lang/Throwable;)V",
        &[wrapped, suppressed_a],
    );
    host.call(
        "java/lang/Throwable",
        "addSuppressed",
        "(Ljava/lang/Throwable;)V",
        &[wrapped, suppressed_b],
    );
    let suppressed = host.call(
        "java/lang/Throwable",
        "getSuppressed",
        "()[Ljava/lang/Throwable;",
        &[wrapped],
    );
    let suppressed_handle = suppressed.as_ref().expect("suppressed array");
    assert_eq!(
        host.rt
            .heap
            .get_field(suppressed_handle, 0)
            .expect("suppressed[0]")
            .as_ref(),
        suppressed_a.as_ref()
    );
    assert_eq!(
        host.rt
            .heap
            .get_field(suppressed_handle, 1)
            .expect("suppressed[1]")
            .as_ref(),
        suppressed_b.as_ref()
    );

    // BiConsumer.accept invokes captured lambda bytecode with both arguments.
    let builder = host.alloc_ref();
    host.call("java/lang/StringBuilder", "<init>", "()V", &[builder]);
    let consumer = host.call(
        "host/BoundaryProbe",
        "biConsumer",
        "(Ljava/lang/StringBuilder;)Ljava/util/function/BiConsumer;",
        &[builder],
    );
    let first_part = host.string("first-");
    let second_part = host.string("second");
    host.call(
        "java/util/function/BiConsumer",
        "accept",
        "(Ljava/lang/Object;Ljava/lang/Object;)V",
        &[consumer, first_part, second_part],
    );
    let appended = host.call(
        "java/lang/StringBuilder",
        "toString",
        "()Ljava/lang/String;",
        &[builder],
    );
    assert_eq!(host.text(appended), "first-second");

    // Comparator.comparing extracts keys through Function and sorts list.
    let function = host.call(
        "host/BoundaryProbe",
        "negateFunction",
        "()Ljava/util/function/Function;",
        &[],
    );
    let comparator = host.call(
        "java/util/Comparator",
        "comparing",
        "(Ljava/util/function/Function;)Ljava/util/Comparator;",
        &[function],
    );
    let sortable = host.alloc_ref();
    host.call("java/util/ArrayList", "<init>", "()V", &[sortable]);
    for value in [1_i32, 3_i32, 2_i32] {
        host.call(
            "java/util/List",
            "add",
            "(Ljava/lang/Object;)Z",
            &[sortable, JValue::I32(value)],
        );
    }
    host.call(
        "java/util/List",
        "sort",
        "(Ljava/util/Comparator;)V",
        &[sortable, comparator],
    );
    let order = [
        host.call(
            "java/util/List",
            "get",
            "(I)Ljava/lang/Object;",
            &[sortable, JValue::I32(0)],
        ),
        host.call(
            "java/util/List",
            "get",
            "(I)Ljava/lang/Object;",
            &[sortable, JValue::I32(1)],
        ),
        host.call(
            "java/util/List",
            "get",
            "(I)Ljava/lang/Object;",
            &[sortable, JValue::I32(2)],
        ),
    ];
    assert_eq!(
        order.map(Host::int),
        [3, 2, 1]
    );

    // java.util.Random constructors and draws use deterministic seeded state.
    let random_a = host.alloc_ref();
    let random_b = host.alloc_ref();
    host.call(
        "java/util/Random",
        "<init>",
        "(J)V",
        &[random_a, JValue::I64(42)],
    );
    host.call(
        "java/util/Random",
        "<init>",
        "(J)V",
        &[random_b, JValue::I64(42)],
    );
    for _ in 0..4 {
        let draw_a = Host::int(host.call(
            "java/util/Random",
            "nextInt",
            "(I)I",
            &[random_a, JValue::I32(1000)],
        ));
        let draw_b = Host::int(host.call(
            "java/util/Random",
            "nextInt",
            "(I)I",
            &[random_b, JValue::I32(1000)],
        ));
        assert_eq!(draw_a, draw_b);
        assert!((0..1000).contains(&draw_a));
    }
    let float_value = Host::double(host.call("java/util/Random", "nextFloat", "()F", &[random_a]));
    assert!((0.0..1.0).contains(&float_value));
    let double_value = Host::double(host.call("java/util/Random", "nextDouble", "()D", &[random_a]));
    assert!((0.0..1.0).contains(&double_value));
    let bool_value = Host::int(host.call("java/util/Random", "nextBoolean", "()Z", &[random_a]));
    assert!(bool_value == 0 || bool_value == 1);
    let default_random = host.alloc_ref();
    host.call(
        "java/util/Random",
        "<init>",
        "()V",
        &[default_random],
    );
    let default_draw = Host::int(host.call(
        "java/util/Random",
        "nextInt",
        "(I)I",
        &[default_random, JValue::I32(17)],
    ));
    assert!((0..17).contains(&default_draw));
    host.call(
        "java/util/Random",
        "setSeed",
        "(J)V",
        &[random_a, JValue::I64(99)],
    );
    host.call(
        "java/util/Random",
        "setSeed",
        "(J)V",
        &[random_b, JValue::I64(99)],
    );
    let seeded_a = Host::int(host.call(
        "java/util/Random",
        "nextInt",
        "(I)I",
        &[random_a, JValue::I32(500)],
    ));
    let seeded_b = Host::int(host.call(
        "java/util/Random",
        "nextInt",
        "(I)I",
        &[random_b, JValue::I32(500)],
    ));
    assert_eq!(seeded_a, seeded_b);
}

#[test]
fn wave3_commands_argument_and_required_builder_chain_are_stateful() {
    let mut host = Host::new();
    let required = "com/mojang/brigadier/builder/RequiredArgumentBuilder";
    let name = host.string("grant");
    let argument_type = host.alloc_ref();
    let builder = host.call(
        "net/minecraft/commands/Commands",
        "argument",
        "(Ljava/lang/String;Lcom/mojang/brigadier/arguments/ArgumentType;)Lcom/mojang/brigadier/builder/RequiredArgumentBuilder;",
        &[name, argument_type],
    );
    let builder_handle = builder.as_ref().expect("required argument builder");
    let builder_name = host.call(required, "getName", "()Ljava/lang/String;", &[builder]);
    assert_eq!(host.text(builder_name), "grant");
    assert_eq!(
        host.call(
            required,
            "getType",
            "()Lcom/mojang/brigadier/arguments/ArgumentType;",
            &[builder],
        )
        .as_ref(),
        argument_type.as_ref()
    );
    assert_eq!(
        host.probe.object_prop(builder_handle, "name").as_ref(),
        name.as_ref()
    );
    assert_eq!(
        host.probe.object_prop(builder_handle, "argument_type").as_ref(),
        argument_type.as_ref()
    );

    let child_name = host.string("amount");
    let child_type = host.alloc_ref();
    let child = host.call(
        "net/minecraft/commands/Commands",
        "argument",
        "(Ljava/lang/String;Lcom/mojang/brigadier/arguments/ArgumentType;)Lcom/mojang/brigadier/builder/RequiredArgumentBuilder;",
        &[child_name, child_type],
    );
    let child_handle = child.as_ref().expect("child argument builder");
    let predicate = host.alloc_ref();
    let command = host.alloc_ref();
    let provider = host.alloc_ref();
    let after_requires = host.call(
        required,
        "requires",
        "(Ljava/util/function/Predicate;)Lcom/mojang/brigadier/builder/RequiredArgumentBuilder;",
        &[builder, predicate],
    );
    assert_eq!(after_requires.as_ref(), Some(builder_handle));
    let after_then = host.call(
        required,
        "then",
        "(Lcom/mojang/brigadier/builder/ArgumentBuilder;)Lcom/mojang/brigadier/builder/RequiredArgumentBuilder;",
        &[builder, child],
    );
    assert_eq!(after_then.as_ref(), Some(builder_handle));
    let after_executes = host.call(
        required,
        "executes",
        "(Lcom/mojang/brigadier/Command;)Lcom/mojang/brigadier/builder/RequiredArgumentBuilder;",
        &[builder, command],
    );
    assert_eq!(after_executes.as_ref(), Some(builder_handle));
    let after_suggests = host.call(
        required,
        "suggests",
        "(Lcom/mojang/brigadier/suggestion/SuggestionProvider;)Lcom/mojang/brigadier/builder/RequiredArgumentBuilder;",
        &[builder, provider],
    );
    assert_eq!(after_suggests.as_ref(), Some(builder_handle));
    assert_eq!(
        host.probe.object_prop(builder_handle, "requirement").as_ref(),
        predicate.as_ref()
    );
    assert_eq!(
        host.probe.object_prop(builder_handle, "command").as_ref(),
        command.as_ref()
    );
    assert_eq!(
        host.probe
            .object_prop(builder_handle, "suggestion_provider")
            .as_ref(),
        provider.as_ref()
    );
    assert_eq!(
        host.call(
            required,
            "getRequirement",
            "()Ljava/util/function/Predicate;",
            &[builder],
        )
        .as_ref(),
        predicate.as_ref()
    );
    assert_eq!(
        host.call(
            required,
            "getCommand",
            "()Lcom/mojang/brigadier/Command;",
            &[builder],
        )
        .as_ref(),
        command.as_ref()
    );
    assert_eq!(
        host.call(
            required,
            "getSuggestionsProvider",
            "()Lcom/mojang/brigadier/suggestion/SuggestionProvider;",
            &[builder],
        )
        .as_ref(),
        provider.as_ref()
    );
    let arguments = host.call(
        required,
        "getArguments",
        "()Ljava/util/Collection;",
        &[builder],
    );
    assert_eq!(
        Host::int(host.call("java/util/ArrayList", "size", "()I", &[arguments])),
        1
    );
    let stored_child = host.call(
        "java/util/ArrayList",
        "get",
        "(I)Ljava/lang/Object;",
        &[arguments, JValue::I32(0)],
    );
    assert_eq!(stored_child.as_ref(), Some(child_handle));
}

#[test]
fn wave3_entity_player_inventory_health_and_messages_are_stateful() {
    let mut host = Host::new();
    let entity_type = host.alloc_ref();
    let level = host.alloc_ref();
    let created = host.call(
        "net/minecraft/world/entity/EntityType",
        "create",
        "(Lnet/minecraft/world/level/Level;)Lnet/minecraft/world/entity/Entity;",
        &[entity_type, level],
    );
    let created_handle = created.as_ref().expect("created entity");
    assert_eq!(
        host.probe.object_prop(created_handle, "entityType").as_ref(),
        entity_type.as_ref()
    );
    assert_eq!(
        host.probe.object_prop(created_handle, "level").as_ref(),
        level.as_ref()
    );
    assert_eq!(
        host.call(
            "net/minecraft/world/entity/Entity",
            "getType",
            "()Lnet/minecraft/world/entity/EntityType;",
            &[created],
        )
        .as_ref(),
        entity_type.as_ref()
    );
    assert_eq!(
        host.call(
            "net/minecraft/world/entity/Entity",
            "level",
            "()Lnet/minecraft/world/level/Level;",
            &[created],
        )
        .as_ref(),
        level.as_ref()
    );

    host.probe
        .set_object_prop(created_handle, "x", JValue::F64(12.75));
    host.probe
        .set_object_prop(created_handle, "y", JValue::F64(64.5));
    host.probe
        .set_object_prop(created_handle, "z", JValue::F64(-7.25));
    let block_pos = host.call(
        "net/minecraft/world/entity/Entity",
        "blockPosition",
        "()Lnet/minecraft/core/BlockPos;",
        &[created],
    );
    assert_eq!(Host::int(host.call(BLOCK_POS, "getX", "()I", &[block_pos])), 12);
    assert_eq!(Host::int(host.call(BLOCK_POS, "getY", "()I", &[block_pos])), 64);
    assert_eq!(Host::int(host.call(BLOCK_POS, "getZ", "()I", &[block_pos])), -8);
    let position = host.call(
        "net/minecraft/world/entity/Entity",
        "position",
        "()Lnet/minecraft/world/phys/Vec3;",
        &[created],
    );
    assert_eq!(
        Host::double(host.call("net/minecraft/world/phys/Vec3", "x", "()D", &[position])),
        12.75
    );
    assert_eq!(
        Host::double(host.call("net/minecraft/world/phys/Vec3", "y", "()D", &[position])),
        64.5
    );
    assert_eq!(
        Host::double(host.call("net/minecraft/world/phys/Vec3", "z", "()D", &[position])),
        -7.25
    );
    assert_eq!(
        Host::int(host.call(
            "net/minecraft/world/entity/Entity",
            "isRemoved",
            "()Z",
            &[created],
        )),
        0
    );
    host.call(
        "net/minecraft/world/entity/Entity",
        "discard",
        "()V",
        &[created],
    );
    assert_eq!(
        Host::int(host.call(
            "net/minecraft/world/entity/Entity",
            "isRemoved",
            "()Z",
            &[created],
        )),
        1
    );
    assert_eq!(
        Host::int(host.probe.object_prop(created_handle, "removed")),
        1
    );
    let uuid_a = host.call(
        "net/minecraft/world/entity/Entity",
        "getUUID",
        "()Ljava/util/UUID;",
        &[created],
    );
    let uuid_b = host.call(
        "net/minecraft/world/entity/Entity",
        "getUUID",
        "()Ljava/util/UUID;",
        &[created],
    );
    assert!(uuid_a.as_ref().is_some());
    assert_eq!(uuid_a.as_ref(), uuid_b.as_ref());
    assert_eq!(
        host.probe.object_prop(created_handle, "uuid").as_ref(),
        uuid_a.as_ref()
    );
    let id_a = Host::int(host.call(
        "net/minecraft/world/entity/Entity",
        "getId",
        "()I",
        &[created],
    ));
    assert!(id_a > 0);
    assert_eq!(
        Host::int(host.call(
            "net/minecraft/world/entity/Entity",
            "getId",
            "()I",
            &[created],
        )),
        id_a
    );
    assert_eq!(
        Host::int(host.probe.object_prop(created_handle, "id")),
        id_a
    );
    let other_entity = host.alloc_ref();
    let id_b = Host::int(host.call(
        "net/minecraft/world/entity/Entity",
        "getId",
        "()I",
        &[other_entity],
    ));
    assert!(id_b > id_a);

    let player = host.alloc_ref();
    let player_handle = player.as_ref().expect("player handle");
    host.probe
        .set_object_prop(player_handle, "x", JValue::F64(-0.5));
    host.probe
        .set_object_prop(player_handle, "y", JValue::F64(70.9));
    host.probe
        .set_object_prop(player_handle, "z", JValue::F64(3.0));
    let player_pos = host.call(
        "net/minecraft/world/entity/player/Player",
        "blockPosition",
        "()Lnet/minecraft/core/BlockPos;",
        &[player],
    );
    assert_eq!(Host::int(host.call(BLOCK_POS, "getX", "()I", &[player_pos])), -1);
    assert_eq!(Host::int(host.call(BLOCK_POS, "getY", "()I", &[player_pos])), 70);
    assert_eq!(Host::int(host.call(BLOCK_POS, "getZ", "()I", &[player_pos])), 3);

    let hand_main = host.static_field(
        "net/minecraft/world/InteractionHand",
        "MAIN_HAND",
        "Lnet/minecraft/world/InteractionHand;",
    );
    let hand_off = host.static_field(
        "net/minecraft/world/InteractionHand",
        "OFF_HAND",
        "Lnet/minecraft/world/InteractionHand;",
    );
    let stack_main = host.alloc_ref();
    host.call(ITEM_STACK, "<init>", "()V", &[stack_main]);
    host.call(
        ITEM_STACK,
        "setCount",
        "(I)V",
        &[stack_main, JValue::I32(23)],
    );
    let stack_off = host.alloc_ref();
    host.call(ITEM_STACK, "<init>", "()V", &[stack_off]);
    host.call(
        ITEM_STACK,
        "setCount",
        "(I)V",
        &[stack_off, JValue::I32(3)],
    );
    let living = host.alloc_ref();
    host.call(
        "net/minecraft/world/entity/LivingEntity",
        "setItemInHand",
        "(Lnet/minecraft/world/InteractionHand;Lnet/minecraft/world/item/ItemStack;)V",
        &[living, hand_off, stack_off],
    );
    assert_eq!(
        host.call(
            "net/minecraft/world/entity/LivingEntity",
            "getOffhandItem",
            "()Lnet/minecraft/world/item/ItemStack;",
            &[living],
        )
        .as_ref(),
        stack_off.as_ref()
    );
    assert_eq!(
        host.call(
            "net/minecraft/world/entity/LivingEntity",
            "getItemInHand",
            "(Lnet/minecraft/world/InteractionHand;)Lnet/minecraft/world/item/ItemStack;",
            &[living, hand_off],
        )
        .as_ref(),
        stack_off.as_ref()
    );
    host.call(
        "net/minecraft/world/entity/LivingEntity",
        "setItemInHand",
        "(Lnet/minecraft/world/InteractionHand;Lnet/minecraft/world/item/ItemStack;)V",
        &[living, hand_main, stack_main],
    );
    assert_eq!(
        host.call(
            "net/minecraft/world/entity/LivingEntity",
            "getMainHandItem",
            "()Lnet/minecraft/world/item/ItemStack;",
            &[living],
        )
        .as_ref(),
        stack_main.as_ref()
    );
    assert_eq!(
        host.call(
            "net/minecraft/world/entity/LivingEntity",
            "getItemInHand",
            "(Lnet/minecraft/world/InteractionHand;)Lnet/minecraft/world/item/ItemStack;",
            &[living, hand_main],
        )
        .as_ref(),
        stack_main.as_ref()
    );
    host.call(
        "net/minecraft/world/entity/player/Player",
        "setItemInHand",
        "(Lnet/minecraft/world/InteractionHand;Lnet/minecraft/world/item/ItemStack;)V",
        &[player, hand_off, stack_off],
    );
    assert_eq!(
        host.call(
            "net/minecraft/world/entity/player/Player",
            "getOffhandItem",
            "()Lnet/minecraft/world/item/ItemStack;",
            &[player],
        )
        .as_ref(),
        stack_off.as_ref()
    );
    assert_eq!(
        host.call(
            "net/minecraft/world/entity/player/Player",
            "getItemInHand",
            "(Lnet/minecraft/world/InteractionHand;)Lnet/minecraft/world/item/ItemStack;",
            &[player, hand_off],
        )
        .as_ref(),
        stack_off.as_ref()
    );

    let inventory = host.call(
        "net/minecraft/world/entity/player/Player",
        "getInventory",
        "()Lnet/minecraft/world/entity/player/Inventory;",
        &[player],
    );
    assert_eq!(
        Host::int(host.call(
            "net/minecraft/world/entity/player/Inventory",
            "getContainerSize",
            "()I",
            &[inventory],
        )),
        36
    );
    let drop_stack = host.alloc_ref();
    host.call(ITEM_STACK, "<init>", "()V", &[drop_stack]);
    host.call(
        ITEM_STACK,
        "setCount",
        "(I)V",
        &[drop_stack, JValue::I32(12)],
    );
    assert_eq!(
        Host::int(host.call(
            "net/minecraft/world/entity/player/Inventory",
            "add",
            "(Lnet/minecraft/world/item/ItemStack;)Z",
            &[inventory, drop_stack],
        )),
        1
    );
    let slot_zero = host.call(
        "net/minecraft/world/entity/player/Inventory",
        "getItem",
        "(I)Lnet/minecraft/world/item/ItemStack;",
        &[inventory, JValue::I32(0)],
    );
    assert_eq!(slot_zero.as_ref(), drop_stack.as_ref());
    assert_eq!(
        Host::int(host.call(ITEM_STACK, "getCount", "()I", &[slot_zero])),
        12
    );
    let removed_part = host.call(
        "net/minecraft/world/entity/player/Inventory",
        "removeItem",
        "(II)Lnet/minecraft/world/item/ItemStack;",
        &[inventory, JValue::I32(0), JValue::I32(5)],
    );
    assert_eq!(
        Host::int(host.call(ITEM_STACK, "getCount", "()I", &[removed_part])),
        5
    );
    let remaining = host.call(
        "net/minecraft/world/entity/player/Inventory",
        "getItem",
        "(I)Lnet/minecraft/world/item/ItemStack;",
        &[inventory, JValue::I32(0)],
    );
    assert_eq!(
        Host::int(host.call(ITEM_STACK, "getCount", "()I", &[remaining])),
        7
    );
    let removed_rest = host.call(
        "net/minecraft/world/entity/player/Inventory",
        "removeItem",
        "(II)Lnet/minecraft/world/item/ItemStack;",
        &[inventory, JValue::I32(0), JValue::I32(99)],
    );
    assert_eq!(
        Host::int(host.call(ITEM_STACK, "getCount", "()I", &[removed_rest])),
        7
    );
    let emptied = host.call(
        "net/minecraft/world/entity/player/Inventory",
        "getItem",
        "(I)Lnet/minecraft/world/item/ItemStack;",
        &[inventory, JValue::I32(0)],
    );
    assert_eq!(
        Host::int(host.call(ITEM_STACK, "getCount", "()I", &[emptied])),
        0
    );
    let set_stack = host.alloc_ref();
    host.call(ITEM_STACK, "<init>", "()V", &[set_stack]);
    host.call(
        ITEM_STACK,
        "setCount",
        "(I)V",
        &[set_stack, JValue::I32(33)],
    );
    host.call(
        "net/minecraft/world/entity/player/Inventory",
        "setItem",
        "(ILnet/minecraft/world/item/ItemStack;)V",
        &[inventory, JValue::I32(7), set_stack],
    );
    assert_eq!(
        host.call(
            "net/minecraft/world/entity/player/Inventory",
            "getItem",
            "(I)Lnet/minecraft/world/item/ItemStack;",
            &[inventory, JValue::I32(7)],
        )
        .as_ref(),
        set_stack.as_ref()
    );

    let mob = host.alloc_ref();
    let mob_handle = mob.as_ref().expect("mob handle");
    assert_eq!(
        Host::double(host.call(
            "net/minecraft/world/entity/LivingEntity",
            "getHealth",
            "()F",
            &[mob],
        )),
        20.0
    );
    host.call(
        "net/minecraft/world/entity/LivingEntity",
        "setHealth",
        "(F)V",
        &[mob, JValue::F64(15.5)],
    );
    assert_eq!(
        Host::double(host.call(
            "net/minecraft/world/entity/LivingEntity",
            "getHealth",
            "()F",
            &[mob],
        )),
        15.5
    );
    host.call(
        "net/minecraft/world/entity/LivingEntity",
        "heal",
        "(F)V",
        &[mob, JValue::F64(3.25)],
    );
    assert_eq!(
        Host::double(host.call(
            "net/minecraft/world/entity/LivingEntity",
            "getHealth",
            "()F",
            &[mob],
        )),
        18.75
    );
    let damage_source = host.alloc_ref();
    assert_eq!(
        Host::int(host.call(
            "net/minecraft/world/entity/LivingEntity",
            "hurt",
            "(Lnet/minecraft/world/damagesource/DamageSource;F)Z",
            &[mob, damage_source, JValue::F64(5.5)],
        )),
        1
    );
    assert_eq!(
        Host::double(host.call(
            "net/minecraft/world/entity/LivingEntity",
            "getHealth",
            "()F",
            &[mob],
        )),
        13.25
    );
    assert_eq!(
        host.probe
            .object_prop(mob_handle, "last_damage_source")
            .as_ref(),
        damage_source.as_ref()
    );
    assert_eq!(
        Host::double(host.probe.object_prop(mob_handle, "last_damage")),
        5.5
    );
    assert_eq!(
        Host::int(host.call(
            "net/minecraft/world/entity/LivingEntity",
            "hurt",
            "(Lnet/minecraft/world/damagesource/DamageSource;F)Z",
            &[mob, damage_source, JValue::F64(100.0)],
        )),
        1
    );
    assert_eq!(
        Host::double(host.call(
            "net/minecraft/world/entity/LivingEntity",
            "getHealth",
            "()F",
            &[mob],
        )),
        0.0
    );
    assert_eq!(
        Host::int(host.call(
            "net/minecraft/world/entity/LivingEntity",
            "hurt",
            "(Lnet/minecraft/world/damagesource/DamageSource;F)Z",
            &[mob, damage_source, JValue::F64(1.0)],
        )),
        0
    );
    host.call(
        "net/minecraft/world/entity/LivingEntity",
        "heal",
        "(F)V",
        &[mob, JValue::F64(10.0)],
    );
    assert_eq!(
        Host::double(host.call(
            "net/minecraft/world/entity/LivingEntity",
            "getHealth",
            "()F",
            &[mob],
        )),
        0.0
    );

    let server_player = host.alloc_ref();
    let server_player_handle = server_player.as_ref().expect("server player handle");
    let text_one = host.string("system-one");
    let component_one = host.call(
        "net/minecraft/network/chat/Component",
        "literal",
        "(Ljava/lang/String;)Lnet/minecraft/network/chat/MutableComponent;",
        &[text_one],
    );
    host.call(
        "net/minecraft/server/level/ServerPlayer",
        "sendSystemMessage",
        "(Lnet/minecraft/network/chat/Component;)V",
        &[server_player, component_one],
    );
    assert_eq!(
        host.probe
            .object_prop(server_player_handle, "chat_message")
            .as_ref(),
        component_one.as_ref()
    );
    assert_eq!(
        Host::int(host.probe.object_prop(server_player_handle, "chat_message_count")),
        1
    );
    let text_two = host.string("system-two");
    let component_two = host.call(
        "net/minecraft/network/chat/Component",
        "literal",
        "(Ljava/lang/String;)Lnet/minecraft/network/chat/MutableComponent;",
        &[text_two],
    );
    host.call(
        "net/minecraft/server/level/ServerPlayer",
        "sendSystemMessage",
        "(Lnet/minecraft/network/chat/Component;)V",
        &[server_player, component_two],
    );
    assert_eq!(
        host.probe
            .object_prop(server_player_handle, "chat_message")
            .as_ref(),
        component_two.as_ref()
    );
    assert_eq!(
        Host::int(host.probe.object_prop(server_player_handle, "chat_message_count")),
        2
    );

    let text_three = host.string("client-chat");
    let component_three = host.call(
        "net/minecraft/network/chat/Component",
        "literal",
        "(Ljava/lang/String;)Lnet/minecraft/network/chat/MutableComponent;",
        &[text_three],
    );
    host.call(
        "net/minecraft/world/entity/player/Player",
        "displayClientMessage",
        "(Lnet/minecraft/network/chat/Component;Z)V",
        &[player, component_three, JValue::I32(0)],
    );
    assert_eq!(
        host.probe
            .object_prop(player_handle, "chat_message")
            .as_ref(),
        component_three.as_ref()
    );
    assert_eq!(
        Host::int(host.probe.object_prop(player_handle, "chat_message_count")),
        1
    );
    let text_four = host.string("client-action-bar");
    let component_four = host.call(
        "net/minecraft/network/chat/Component",
        "literal",
        "(Ljava/lang/String;)Lnet/minecraft/network/chat/MutableComponent;",
        &[text_four],
    );
    host.call(
        "net/minecraft/world/entity/player/Player",
        "displayClientMessage",
        "(Lnet/minecraft/network/chat/Component;Z)V",
        &[player, component_four, JValue::I32(1)],
    );
    assert_eq!(
        host.probe
            .object_prop(player_handle, "action_bar_message")
            .as_ref(),
        component_four.as_ref()
    );
    assert_eq!(
        Host::int(host.probe.object_prop(player_handle, "action_bar_count")),
        1
    );
    assert_eq!(
        host.probe
            .object_prop(player_handle, "chat_message")
            .as_ref(),
        component_three.as_ref()
    );
}

#[test]
fn wave3_world_chunk_and_random_host_boundaries_are_stateful() {
    let mut host = Host::new();
    let level = host.alloc_ref();
    let level_handle = level.as_ref().expect("level handle");
    let random_a = host.call(
        LEVEL,
        "getRandom",
        "()Lnet/minecraft/util/RandomSource;",
        &[level],
    );
    let random_b = host.call(
        LEVEL,
        "getRandom",
        "()Lnet/minecraft/util/RandomSource;",
        &[level],
    );
    assert!(random_a.as_ref().is_some());
    assert_eq!(random_a.as_ref(), random_b.as_ref());
    assert_eq!(
        host.probe.object_prop(level_handle, "random").as_ref(),
        random_a.as_ref()
    );
    host.call(
        "net/minecraft/util/RandomSource",
        "setSeed",
        "(J)V",
        &[random_a, JValue::I64(1234567)],
    );
    let draw_a = Host::int(host.call(
        "net/minecraft/util/RandomSource",
        "nextInt",
        "(I)I",
        &[random_a, JValue::I32(1000)],
    ));
    let draw_b = Host::int(host.call(
        "net/minecraft/util/RandomSource",
        "nextInt",
        "(I)I",
        &[random_a, JValue::I32(1000)],
    ));
    assert!((0..1000).contains(&draw_a));
    host.call(
        "net/minecraft/util/RandomSource",
        "setSeed",
        "(J)V",
        &[random_b, JValue::I64(1234567)],
    );
    let draw_c = Host::int(host.call(
        "net/minecraft/util/RandomSource",
        "nextInt",
        "(I)I",
        &[random_b, JValue::I32(1000)],
    ));
    let draw_d = Host::int(host.call(
        "net/minecraft/util/RandomSource",
        "nextInt",
        "(I)I",
        &[random_b, JValue::I32(1000)],
    ));
    assert_eq!(draw_a, draw_c);
    assert_eq!(draw_b, draw_d);
    let _ = Host::int(host.call(
        "net/minecraft/util/RandomSource",
        "nextInt",
        "()I",
        &[random_a],
    ));
    let float_value = Host::double(host.call(
        "net/minecraft/util/RandomSource",
        "nextFloat",
        "()F",
        &[random_a],
    ));
    assert!((0.0..1.0).contains(&float_value));
    let double_value = Host::double(host.call(
        "net/minecraft/util/RandomSource",
        "nextDouble",
        "()D",
        &[random_a],
    ));
    assert!((0.0..1.0).contains(&double_value));
    let bool_value = Host::int(host.call(
        "net/minecraft/util/RandomSource",
        "nextBoolean",
        "()Z",
        &[random_a],
    ));
    assert!(bool_value == 0 || bool_value == 1);

    let server_level = host.alloc_ref();
    let chunk_source = host.call(
        SERVER_LEVEL,
        "getChunkSource",
        "()Lnet/minecraft/server/level/ServerChunkCache;",
        &[server_level],
    );
    let chunk_source_again = host.call(
        SERVER_LEVEL,
        "getChunkSource",
        "()Lnet/minecraft/server/level/ServerChunkCache;",
        &[server_level],
    );
    assert!(chunk_source.as_ref().is_some());
    assert_eq!(chunk_source.as_ref(), chunk_source_again.as_ref());
    let chunk_source_handle = chunk_source.as_ref().expect("chunk source handle");
    assert_eq!(
        host.probe.object_prop(chunk_source_handle, "level").as_ref(),
        server_level.as_ref()
    );
    let level_chunk_source = host.call(
        LEVEL,
        "getChunkSource",
        "()Lnet/minecraft/world/level/chunk/ChunkSource;",
        &[server_level],
    );
    assert_eq!(level_chunk_source.as_ref(), chunk_source.as_ref());

    let pos = new_block_pos(&mut host, 17, 64, -1);
    let other_pos = new_block_pos(&mut host, 0, 64, 0);
    let state = new_block_state(&mut host);
    assert_eq!(
        Host::int(host.call(
            LEVEL,
            "hasChunk",
            "(II)Z",
            &[level, JValue::I32(1), JValue::I32(-1)],
        )),
        0
    );
    assert_eq!(
        Host::int(host.call(
            LEVEL,
            "isLoaded",
            "(Lnet/minecraft/core/BlockPos;)Z",
            &[level, pos],
        )),
        0
    );
    assert_eq!(
        Host::int(host.call(
            LEVEL,
            "setBlockAndUpdate",
            "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;)Z",
            &[level, pos, state],
        )),
        1
    );
    assert_eq!(
        Host::int(host.call(
            LEVEL,
            "hasChunk",
            "(II)Z",
            &[level, JValue::I32(1), JValue::I32(-1)],
        )),
        1
    );
    assert_eq!(
        Host::int(host.call(
            LEVEL,
            "hasChunk",
            "(II)Z",
            &[level, JValue::I32(0), JValue::I32(0)],
        )),
        0
    );
    assert_eq!(
        Host::int(host.call(
            LEVEL,
            "isLoaded",
            "(Lnet/minecraft/core/BlockPos;)Z",
            &[level, pos],
        )),
        1
    );
    assert_eq!(
        Host::int(host.call(
            LEVEL,
            "isLoaded",
            "(Lnet/minecraft/core/BlockPos;)Z",
            &[level, other_pos],
        )),
        0
    );
    let stored = host.call(
        LEVEL,
        "getBlockState",
        "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/state/BlockState;",
        &[level, pos],
    );
    assert_eq!(stored.as_ref(), state.as_ref());
    assert_eq!(
        Host::int(host.call(
            LEVEL,
            "removeBlock",
            "(Lnet/minecraft/core/BlockPos;Z)Z",
            &[level, pos, JValue::I32(0)],
        )),
        1
    );
    assert_eq!(
        Host::int(host.call(
            LEVEL,
            "removeBlock",
            "(Lnet/minecraft/core/BlockPos;Z)Z",
            &[level, pos, JValue::I32(0)],
        )),
        0
    );
    let after_remove = host.call(
        LEVEL,
        "getBlockState",
        "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/state/BlockState;",
        &[level, pos],
    );
    assert_ne!(after_remove.as_ref(), state.as_ref());
}

#[test]
fn wave3_bytebuf_codecs_operations_and_maps_are_stateful() {
    let mut host = Host::new();
    let base = host.static_field(
        "net/minecraft/network/codec/ByteBufCodecs",
        "VAR_INT",
        "Lnet/minecraft/network/codec/StreamCodec;",
    );
    let string_codec = host.static_field(
        "net/minecraft/network/codec/ByteBufCodecs",
        "STRING_UTF8",
        "Lnet/minecraft/network/codec/StreamCodec;",
    );

    let list_op = host.call(
        "net/minecraft/network/codec/ByteBufCodecs",
        "list",
        "()Lnet/minecraft/network/codec/StreamCodec$CodecOperation;",
        &[],
    );
    let list_op_handle = list_op.as_ref().expect("list operation");
    assert_eq!(
        host.text(host.probe.object_prop(list_op_handle, "codec_operation")),
        "list"
    );
    let list_codec = host.call(
        STREAM_CODEC,
        "apply",
        "(Lnet/minecraft/network/codec/StreamCodec$CodecOperation;)Lnet/minecraft/network/codec/StreamCodec;",
        &[base, list_op],
    );
    assert!(list_codec.as_ref().is_some());
    assert_ne!(list_codec.as_ref(), base.as_ref());
    let values = host.alloc_ref();
    host.call("java/util/ArrayList", "<init>", "()V", &[values]);
    for value in [11, 22, 33] {
        assert_eq!(
            Host::int(host.call(
                "java/util/ArrayList",
                "add",
                "(Ljava/lang/Object;)Z",
                &[values, JValue::I32(value)],
            )),
            1
        );
    }
    let buf = new_byte_buf(&mut host);
    host.call(
        STREAM_CODEC,
        "encode",
        "(Ljava/lang/Object;Ljava/lang/Object;)V",
        &[list_codec, buf, values],
    );
    let decoded = host.call(
        STREAM_CODEC,
        "decode",
        "(Ljava/lang/Object;)Ljava/lang/Object;",
        &[list_codec, buf],
    );
    assert_eq!(
        Host::int(host.call("java/util/List", "size", "()I", &[decoded])),
        3
    );
    assert_eq!(
        Host::int(host.call(
            "java/util/List",
            "get",
            "(I)Ljava/lang/Object;",
            &[decoded, JValue::I32(0)],
        )),
        11
    );
    assert_eq!(
        Host::int(host.call(
            "java/util/List",
            "get",
            "(I)Ljava/lang/Object;",
            &[decoded, JValue::I32(2)],
        )),
        33
    );

    let list_max_op = host.call(
        "net/minecraft/network/codec/ByteBufCodecs",
        "list",
        "(I)Lnet/minecraft/network/codec/StreamCodec$CodecOperation;",
        &[JValue::I32(7)],
    );
    let list_max_handle = list_max_op.as_ref().expect("bounded list operation");
    assert_eq!(
        Host::int(host.probe.object_prop(list_max_handle, "max")),
        7
    );
    let list_max_codec = host.call(
        STREAM_CODEC,
        "apply",
        "(Lnet/minecraft/network/codec/StreamCodec$CodecOperation;)Lnet/minecraft/network/codec/StreamCodec;",
        &[base, list_max_op],
    );
    let list_max_codec_handle = list_max_codec.as_ref().expect("bounded list codec");
    assert_eq!(
        Host::int(host.probe.object_prop(list_max_codec_handle, "max")),
        7
    );
    let values_two = host.alloc_ref();
    host.call("java/util/ArrayList", "<init>", "()V", &[values_two]);
    for value in [5, 6] {
        host.call(
            "java/util/ArrayList",
            "add",
            "(Ljava/lang/Object;)Z",
            &[values_two, JValue::I32(value)],
        );
    }
    let buf_two = new_byte_buf(&mut host);
    host.call(
        STREAM_CODEC,
        "encode",
        "(Ljava/lang/Object;Ljava/lang/Object;)V",
        &[list_max_codec, buf_two, values_two],
    );
    let decoded_two = host.call(
        STREAM_CODEC,
        "decode",
        "(Ljava/lang/Object;)Ljava/lang/Object;",
        &[list_max_codec, buf_two],
    );
    assert_eq!(
        Host::int(host.call("java/util/List", "size", "()I", &[decoded_two])),
        2
    );
    assert_eq!(
        Host::int(host.call(
            "java/util/List",
            "get",
            "(I)Ljava/lang/Object;",
            &[decoded_two, JValue::I32(1)],
        )),
        6
    );

    let factory = host.alloc_ref();
    let collection_op = host.call(
        "net/minecraft/network/codec/ByteBufCodecs",
        "collection",
        "(Ljava/util/function/IntFunction;)Lnet/minecraft/network/codec/StreamCodec$CodecOperation;",
        &[factory],
    );
    let collection_op_handle = collection_op.as_ref().expect("collection operation");
    assert_eq!(
        host.probe
            .object_prop(collection_op_handle, "factory")
            .as_ref(),
        factory.as_ref()
    );
    let collection_codec = host.call(
        STREAM_CODEC,
        "apply",
        "(Lnet/minecraft/network/codec/StreamCodec$CodecOperation;)Lnet/minecraft/network/codec/StreamCodec;",
        &[base, collection_op],
    );
    let values_three = host.alloc_ref();
    host.call("java/util/ArrayList", "<init>", "()V", &[values_three]);
    for value in [9, 10] {
        host.call(
            "java/util/ArrayList",
            "add",
            "(Ljava/lang/Object;)Z",
            &[values_three, JValue::I32(value)],
        );
    }
    let buf_three = new_byte_buf(&mut host);
    host.call(
        STREAM_CODEC,
        "encode",
        "(Ljava/lang/Object;Ljava/lang/Object;)V",
        &[collection_codec, buf_three, values_three],
    );
    let decoded_three = host.call(
        STREAM_CODEC,
        "decode",
        "(Ljava/lang/Object;)Ljava/lang/Object;",
        &[collection_codec, buf_three],
    );
    assert_eq!(
        Host::int(host.call("java/util/List", "size", "()I", &[decoded_three])),
        2
    );
    assert_eq!(
        Host::int(host.call(
            "java/util/List",
            "get",
            "(I)Ljava/lang/Object;",
            &[decoded_three, JValue::I32(0)],
        )),
        9
    );

    let optional_codec = host.call(
        "net/minecraft/network/codec/ByteBufCodecs",
        "optional",
        "(Lnet/minecraft/network/codec/StreamCodec;)Lnet/minecraft/network/codec/StreamCodec;",
        &[base],
    );
    let buf_four = new_byte_buf(&mut host);
    host.call(
        STREAM_CODEC,
        "encode",
        "(Ljava/lang/Object;Ljava/lang/Object;)V",
        &[optional_codec, buf_four, JValue::I32(55)],
    );
    assert_eq!(
        Host::int(host.call(
            STREAM_CODEC,
            "decode",
            "(Ljava/lang/Object;)Ljava/lang/Object;",
            &[optional_codec, buf_four],
        )),
        55
    );
    let buf_five = new_byte_buf(&mut host);
    host.call(
        STREAM_CODEC,
        "encode",
        "(Ljava/lang/Object;Ljava/lang/Object;)V",
        &[optional_codec, buf_five, JValue::Null],
    );
    assert!(host
        .call(
            STREAM_CODEC,
            "decode",
            "(Ljava/lang/Object;)Ljava/lang/Object;",
            &[optional_codec, buf_five],
        )
        .as_ref()
        .is_none());

    let map_codec = host.call(
        "net/minecraft/network/codec/ByteBufCodecs",
        "map",
        "(Ljava/util/function/IntFunction;Lnet/minecraft/network/codec/StreamCodec;Lnet/minecraft/network/codec/StreamCodec;)Lnet/minecraft/network/codec/StreamCodec;",
        &[JValue::Null, string_codec, base],
    );
    let map = host.alloc_ref();
    host.call("java/util/HashMap", "<init>", "()V", &[map]);
    let key_a = host.string("alpha");
    let key_b = host.string("beta");
    host.call(
        "java/util/Map",
        "put",
        "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;",
        &[map, key_a, JValue::I32(42)],
    );
    host.call(
        "java/util/Map",
        "put",
        "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;",
        &[map, key_b, JValue::I32(7)],
    );
    let buf_six = new_byte_buf(&mut host);
    host.call(
        STREAM_CODEC,
        "encode",
        "(Ljava/lang/Object;Ljava/lang/Object;)V",
        &[map_codec, buf_six, map],
    );
    let decoded_map = host.call(
        STREAM_CODEC,
        "decode",
        "(Ljava/lang/Object;)Ljava/lang/Object;",
        &[map_codec, buf_six],
    );
    assert_eq!(
        Host::int(host.call(
            "java/util/Map",
            "get",
            "(Ljava/lang/Object;)Ljava/lang/Object;",
            &[decoded_map, key_a],
        )),
        42
    );
    assert_eq!(
        Host::int(host.call(
            "java/util/Map",
            "get",
            "(Ljava/lang/Object;)Ljava/lang/Object;",
            &[decoded_map, key_b],
        )),
        7
    );

    let codec = host.static_field(
        "com/mojang/serialization/Codec",
        "STRING",
        "Lcom/mojang/serialization/Codec;",
    );
    let from_codec = host.call(
        "net/minecraft/network/codec/ByteBufCodecs",
        "fromCodec",
        "(Lcom/mojang/serialization/Codec;)Lnet/minecraft/network/codec/StreamCodec;",
        &[codec],
    );
    let payload_one = host.string("payload-one");
    let buf_seven = new_byte_buf(&mut host);
    host.call(
        STREAM_CODEC,
        "encode",
        "(Ljava/lang/Object;Ljava/lang/Object;)V",
        &[from_codec, buf_seven, payload_one],
    );
    let decoded_one = host.call(
        STREAM_CODEC,
        "decode",
        "(Ljava/lang/Object;)Ljava/lang/Object;",
        &[from_codec, buf_seven],
    );
    assert_eq!(host.text(decoded_one), "payload-one");

    let from_registries = host.call(
        "net/minecraft/network/codec/ByteBufCodecs",
        "fromCodecWithRegistries",
        "(Lcom/mojang/serialization/Codec;)Lnet/minecraft/network/codec/StreamCodec;",
        &[codec],
    );
    let from_registries_handle = from_registries.as_ref().expect("registries codec");
    assert_eq!(
        Host::int(host.probe.object_prop(from_registries_handle, "with_registries")),
        1
    );
    let payload_two = host.string("payload-two");
    let buf_eight = new_byte_buf(&mut host);
    host.call(
        STREAM_CODEC,
        "encode",
        "(Ljava/lang/Object;Ljava/lang/Object;)V",
        &[from_registries, buf_eight, payload_two],
    );
    let decoded_two = host.call(
        STREAM_CODEC,
        "decode",
        "(Ljava/lang/Object;)Ljava/lang/Object;",
        &[from_registries, buf_eight],
    );
    assert_eq!(host.text(decoded_two), "payload-two");

    let registry_key = host.static_field(
        "net/minecraft/core/registries/Registries",
        "ITEM",
        "Lnet/minecraft/resources/ResourceKey;",
    );
    let registry_codec = host.call(
        "net/minecraft/network/codec/ByteBufCodecs",
        "registry",
        "(Lnet/minecraft/resources/ResourceKey;)Lnet/minecraft/network/codec/StreamCodec;",
        &[registry_key],
    );
    let registry_codec_handle = registry_codec.as_ref().expect("registry codec");
    assert_eq!(
        host.probe
            .object_prop(registry_codec_handle, "registry_key")
            .as_ref(),
        registry_key.as_ref()
    );
    let buf_nine = new_byte_buf(&mut host);
    host.call(
        STREAM_CODEC,
        "encode",
        "(Ljava/lang/Object;Ljava/lang/Object;)V",
        &[registry_codec, buf_nine, JValue::Null],
    );
    assert!(host
        .call(
            STREAM_CODEC,
            "decode",
            "(Ljava/lang/Object;)Ljava/lang/Object;",
            &[registry_codec, buf_nine],
        )
        .as_ref()
        .is_none());
}
