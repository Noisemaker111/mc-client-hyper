//! Proof for the expanded JVM interpreter + mod shims: assembles
//! real JVM `.class` binaries exercising `StringBuilder`/`String`,
//! `invokedynamic StringConcatFactory`, `ArrayList`/`Iterator`
//! (via `List`), `HashMap`, `newarray`/`tableswitch`/bitwise/
//! `lcmp`/`Optional`, `ResourceLocation`, `BlockPos`, `ItemStack`,
//! `CompoundTag`, `dload`/`dstore`, and a fail-closed negative
//! control — all with zero JVM.

use mchyper_jvmrt_core::classloader::{ClassLoadError, ModClassLoader};
use mchyper_jvmrt_core::heap::JValue;
use mchyper_jvmrt_core::mc_thunks::McRuntime;
use mchyper_jvmrt_core::mod_shims::register_default_mod_shims;

// ---------- minimal .class assembler ----------

#[derive(Clone, PartialEq)]
enum Cp {
    Utf8(String),
    Class(u16),
    Str(u16),
    Methodref(u16, u16),
    InterfaceMethodref(u16, u16),
    NameAndType(u16, u16),
    MethodHandle(u8, u16),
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

    fn string_cp(&mut self, text: &str) -> u16 {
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

    fn interface_methodref(&mut self, owner: &str, name: &str, descriptor: &str) -> u16 {
        let class_index = self.class(owner);
        let nat_index = self.nat(name, descriptor);
        self.push(Cp::InterfaceMethodref(class_index, nat_index))
    }

    fn encode_into(&self, out: &mut Vec<u8>) {
        push_u2(out, self.entries.len() as u16);
        for entry in self.entries.iter().skip(1).flatten() {
            match entry {
                Cp::Utf8(text) => {
                    out.push(1);
                    push_u2(out, text.len() as u16);
                    out.extend_from_slice(text.as_bytes());
                }
                Cp::Class(name_index) => {
                    out.push(7);
                    push_u2(out, *name_index);
                }
                Cp::Str(string_index) => {
                    out.push(8);
                    push_u2(out, *string_index);
                }
                Cp::Methodref(class_index, nat_index) => {
                    out.push(10);
                    push_u2(out, *class_index);
                    push_u2(out, *nat_index);
                }
                Cp::InterfaceMethodref(class_index, nat_index) => {
                    out.push(11);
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
    name: &'static str,
    descriptor: &'static str,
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

fn push_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn ref_code(op: u8, index: u16) -> Vec<u8> {
    vec![op, (index >> 8) as u8, (index & 0xFF) as u8]
}

fn iface_code(index: u16) -> Vec<u8> {
    vec![0xB9, (index >> 8) as u8, (index & 0xFF) as u8, 1, 0]
}

fn ldc_code(index: u16) -> Vec<u8> {
    if index < 256 {
        vec![0x12, index as u8]
    } else {
        vec![0x13, (index >> 8) as u8, (index & 0xFF) as u8]
    }
}

fn bipush(value: i8) -> Vec<u8> {
    vec![0x10, value as u8]
}

fn iload_n(index: u8) -> Vec<u8> {
    vec![0x15, index]
}

fn istore_n(index: u8) -> Vec<u8> {
    vec![0x36, index]
}

fn aload_n(index: u8) -> Vec<u8> {
    vec![0x19, index]
}

fn astore_n(index: u8) -> Vec<u8> {
    vec![0x3A, index]
}

fn cat(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

fn patch_branch(code: &mut [u8], opcode_pos: usize, target: usize) {
    let offset = target as i32 - opcode_pos as i32;
    code[opcode_pos + 1] = (offset >> 8) as u8;
    code[opcode_pos + 2] = (offset & 0xFF) as u8;
}

fn patch_i32(code: &mut [u8], pos: usize, value: i32) {
    code[pos..pos + 4].copy_from_slice(&value.to_be_bytes());
}

fn build_class(
    cp: &mut CpBuilder,
    name: &str,
    methods: Vec<MethodSpec>,
    bootstrap_methods: Vec<(u16, Vec<u16>)>,
) -> Vec<u8> {
    let this_index = cp.class(name);
    let super_index = cp.class("java/lang/Object");
    let code_index = cp.utf8("Code");
    let method_refs: Vec<(u16, u16, u16)> = methods
        .iter()
        .map(|method| {
            (
                0x0009_u16,
                cp.utf8(method.name),
                cp.utf8(method.descriptor),
            )
        })
        .collect();
    let bootstrap_name_index = if bootstrap_methods.is_empty() {
        0
    } else {
        cp.utf8("BootstrapMethods")
    };
    let mut out: Vec<u8> = Vec::new();
    push_u4(&mut out, [0xCA, 0xFE, 0xBA, 0xBE]);
    push_u2(&mut out, 0); // minor
    push_u2(&mut out, 65); // major (Java 21)
    cp.encode_into(&mut out);
    push_u2(&mut out, 0x0021); // public + super
    push_u2(&mut out, this_index);
    push_u2(&mut out, super_index);
    push_u2(&mut out, 0); // interfaces
    push_u2(&mut out, 0); // fields
    push_u2(&mut out, method_refs.len() as u16);
    for (method, (access, name_index, descriptor_index)) in methods.iter().zip(&method_refs) {
        push_u2(&mut out, *access);
        push_u2(&mut out, *name_index);
        push_u2(&mut out, *descriptor_index);
        push_u2(&mut out, 1); // one attribute: Code
        push_u2(&mut out, code_index);
        push_u4(&mut out, (12 + method.code.len() as u32).to_be_bytes());
        push_u2(&mut out, method.max_stack);
        push_u2(&mut out, method.max_locals);
        push_u4(&mut out, (method.code.len() as u32).to_be_bytes());
        out.extend_from_slice(&method.code);
        push_u2(&mut out, 0); // exception table
        push_u2(&mut out, 0); // code attributes
    }
    if bootstrap_methods.is_empty() {
        push_u2(&mut out, 0); // class attributes
    } else {
        push_u2(&mut out, 1);
        push_u2(&mut out, bootstrap_name_index);
        let payload_len: u32 = bootstrap_methods
            .iter()
            .map(|(_, args)| 4 + 2 * args.len() as u32)
            .sum::<u32>()
            + 2;
        push_u4(&mut out, payload_len.to_be_bytes());
        push_u2(&mut out, bootstrap_methods.len() as u16);
        for (handle_index, args) in &bootstrap_methods {
            push_u2(&mut out, *handle_index);
            push_u2(&mut out, args.len() as u16);
            for arg in args {
                push_u2(&mut out, *arg);
            }
        }
    }
    out
}

fn probe_bytes() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    // StringBuilder / String
    let sb_class = cp.class("java/lang/StringBuilder");
    let sb_init = cp.methodref("java/lang/StringBuilder", "<init>", "()V");
    let sb_append = cp.methodref(
        "java/lang/StringBuilder",
        "append",
        "(Ljava/lang/String;)Ljava/lang/StringBuilder;",
    );
    let sb_to_string = cp.methodref("java/lang/StringBuilder", "toString", "()Ljava/lang/String;");
    let str_equals = cp.methodref("java/lang/String", "equals", "(Ljava/lang/Object;)Z");
    let str_hash = cp.methodref("java/lang/String", "hashCode", "()I");
    let str_class = cp.class("java/lang/String");
    let stone = cp.string_cp("minecraft:stone");
    // invokedynamic concat
    let recipe = cp.string_cp("pos=\u{1}:\u{1}");
    let idy_nat = cp.nat("makeConcatWithConstants", "(II)Ljava/lang/String;");
    let idy_cp = cp.push(Cp::InvokeDynamic(0, idy_nat));
    let concat_target = cp.methodref(
        "java/lang/invoke/StringConcatFactory",
        "makeConcatWithConstants",
        "(Ljava/lang/invoke/MethodHandles$Lookup;Ljava/lang/String;Ljava/lang/invoke/MethodType;)Ljava/lang/invoke/CallSite;",
    );
    let concat_handle = cp.push(Cp::MethodHandle(6, concat_target));
    // ArrayList / List / Iterator
    let list_class = cp.class("java/util/ArrayList");
    let list_init = cp.methodref("java/util/ArrayList", "<init>", "()V");
    let list_add = cp.methodref("java/util/ArrayList", "add", "(Ljava/lang/Object;)Z");
    let list_size = cp.methodref("java/util/ArrayList", "size", "()I");
    let list_iterator =
        cp.interface_methodref("java/util/List", "iterator", "()Ljava/util/Iterator;");
    let iter_has_next = cp.interface_methodref("java/util/Iterator", "hasNext", "()Z");
    let iter_next = cp.interface_methodref("java/util/Iterator", "next", "()Ljava/lang/Object;");
    let str_a = cp.string_cp("a");
    let str_b = cp.string_cp("b");
    let str_c = cp.string_cp("c");
    // HashMap
    let map_class = cp.class("java/util/HashMap");
    let map_init = cp.methodref("java/util/HashMap", "<init>", "()V");
    let map_put = cp.methodref(
        "java/util/HashMap",
        "put",
        "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;",
    );
    let map_get = cp.methodref("java/util/HashMap", "get", "(Ljava/lang/Object;)Ljava/lang/Object;");
    let map_contains =
        cp.methodref("java/util/HashMap", "containsKey", "(Ljava/lang/Object;)Z");
    let map_size = cp.methodref("java/util/HashMap", "size", "()I");
    let str_k = cp.string_cp("k");
    let str_v = cp.string_cp("v");
    // Optional + arrays/switch probe
    let opt_of_nullable =
        cp.methodref("java/util/Optional", "ofNullable", "(Ljava/lang/Object;)Ljava/util/Optional;");
    let opt_or_else =
        cp.methodref("java/util/Optional", "orElse", "(Ljava/lang/Object;)Ljava/lang/Object;");
    let fallback = cp.string_cp("fallback");
    // ResourceLocation / BlockPos / CompoundTag / ItemStack
    let rl_from = cp.methodref(
        "net/minecraft/resources/ResourceLocation",
        "fromNamespaceAndPath",
        "(Ljava/lang/String;Ljava/lang/String;)Lnet/minecraft/resources/ResourceLocation;",
    );
    let rl_ns = cp.methodref(
        "net/minecraft/resources/ResourceLocation",
        "getNamespace",
        "()Ljava/lang/String;",
    );
    let rl_path = cp.methodref(
        "net/minecraft/resources/ResourceLocation",
        "getPath",
        "()Ljava/lang/String;",
    );
    let rl_to_string = cp.methodref(
        "net/minecraft/resources/ResourceLocation",
        "toString",
        "()Ljava/lang/String;",
    );
    let str_demo = cp.string_cp("demo");
    let str_pipe = cp.string_cp("pipe");
    let str_demo_pipe = cp.string_cp("demo:pipe");
    let bp_class = cp.class("net/minecraft/core/BlockPos");
    let bp_init = cp.methodref("net/minecraft/core/BlockPos", "<init>", "(III)V");
    let bp_above = cp.methodref("net/minecraft/core/BlockPos", "above", "()Lnet/minecraft/core/BlockPos;");
    let bp_east = cp.methodref("net/minecraft/core/BlockPos", "east", "()Lnet/minecraft/core/BlockPos;");
    let bp_get_x = cp.methodref("net/minecraft/core/BlockPos", "getX", "()I");
    let bp_get_y = cp.methodref("net/minecraft/core/BlockPos", "getY", "()I");
    let bp_get_z = cp.methodref("net/minecraft/core/BlockPos", "getZ", "()I");
    let tag_class = cp.class("net/minecraft/nbt/CompoundTag");
    let tag_init = cp.methodref("net/minecraft/nbt/CompoundTag", "<init>", "()V");
    let tag_put_int = cp.methodref("net/minecraft/nbt/CompoundTag", "putInt", "(Ljava/lang/String;I)V");
    let tag_get_int = cp.methodref("net/minecraft/nbt/CompoundTag", "getInt", "(Ljava/lang/String;)I");
    let tag_put_string = cp.methodref(
        "net/minecraft/nbt/CompoundTag",
        "putString",
        "(Ljava/lang/String;Ljava/lang/String;)V",
    );
    let tag_get_string =
        cp.methodref("net/minecraft/nbt/CompoundTag", "getString", "(Ljava/lang/String;)Ljava/lang/String;");
    let tag_put_bool =
        cp.methodref("net/minecraft/nbt/CompoundTag", "putBoolean", "(Ljava/lang/String;Z)V");
    let tag_get_bool = cp.methodref("net/minecraft/nbt/CompoundTag", "getBoolean", "(Ljava/lang/String;)Z");
    let tag_contains = cp.methodref("net/minecraft/nbt/CompoundTag", "contains", "(Ljava/lang/String;)Z");
    let tag_remove = cp.methodref("net/minecraft/nbt/CompoundTag", "remove", "(Ljava/lang/String;)V");
    let str_count = cp.string_cp("count");
    let str_name = cp.string_cp("name");
    let str_flag = cp.string_cp("flag");
    let str_nope = cp.string_cp("nope");
    let item_class = cp.class("net/minecraft/world/item/ItemStack");
    let item_init = cp.methodref("net/minecraft/world/item/ItemStack", "<init>", "()V");
    let item_set_count = cp.methodref("net/minecraft/world/item/ItemStack", "setCount", "(I)V");
    let item_grow = cp.methodref("net/minecraft/world/item/ItemStack", "grow", "(I)V");
    let item_shrink = cp.methodref("net/minecraft/world/item/ItemStack", "shrink", "(I)V");
    let item_get_count = cp.methodref("net/minecraft/world/item/ItemStack", "getCount", "()I");
    let missing_go = cp.methodref("external/Missing", "go", "()I");

    // sb_hash()I: new StringBuilder().append("minecraft:stone").toString().hashCode()
    let sb_body = cat(&[
        ref_code(0xBB, sb_class),
        vec![0x59],
        ref_code(0xB7, sb_init),
        ldc_code(stone),
        ref_code(0xB6, sb_append),
        ref_code(0xB6, sb_to_string),
        vec![0x4B], // astore_0
        vec![0x2A], // aload_0
        ref_code(0xB6, str_hash),
        vec![0xAC],
    ]);
    // sb_equals()Z: same string, String.equals
    let sb_equals_body = cat(&[
        ref_code(0xBB, sb_class),
        vec![0x59],
        ref_code(0xB7, sb_init),
        ldc_code(stone),
        ref_code(0xB6, sb_append),
        ref_code(0xB6, sb_to_string),
        vec![0x4B],
        vec![0x2A],
        ldc_code(stone),
        ref_code(0xB6, str_equals),
        vec![0xAC],
    ]);
    // concat(II)String
    let concat_body = cat(&[
        vec![0x1A, 0x1B], // iload_0, iload_1
        ref_code(0xBA, idy_cp),
        vec![0x00, 0x00],
        vec![0xB0],
    ]);
    // list_count()I: add a,b,c; iterate via List/Iterator; return seen + size
    let mut list_code: Vec<u8> = cat(&[
        ref_code(0xBB, list_class),
        vec![0x59],
        ref_code(0xB7, list_init),
        vec![0x4B],
    ]);
    for element in [str_a, str_b, str_c] {
        list_code.extend(cat(&[
            vec![0x2A],
            ldc_code(element),
            ref_code(0xB6, list_add),
            vec![0x57],
        ]));
    }
    list_code.extend(cat(&[
        vec![0x2A],
        iface_code(list_iterator),
        vec![0x4C], // astore_1
        vec![0x03, 0x3D], // iconst_0, istore_2
    ]));
    let loop_pos = list_code.len();
    list_code.extend(cat(&[vec![0x2B], iface_code(iter_has_next)])); // aload_1
    let ifeq_pos = list_code.len();
    list_code.extend([0x99, 0, 0]);
    list_code.extend(cat(&[
        vec![0x2B],
        iface_code(iter_next),
        vec![0x57], // pop
        vec![0x1C], // iload_2
        vec![0x04, 0x60, 0x3D], // iconst_1, iadd, istore_2
    ]));
    let goto_pos = list_code.len();
    list_code.extend([0xA7, 0, 0]);
    let list_end = list_code.len();
    patch_branch(&mut list_code, ifeq_pos, list_end);
    patch_branch(&mut list_code, goto_pos, loop_pos);
    list_code.extend(cat(&[
        vec![0x1C],
        vec![0x2A],
        ref_code(0xB6, list_size),
        vec![0x60, 0xAC],
    ]));

    // map_probe()I: put/get-equals/containsKey/size -> 1+1+1
    let map_body = cat(&[
        ref_code(0xBB, map_class),
        vec![0x59],
        ref_code(0xB7, map_init),
        vec![0x4B],
        vec![0x2A],
        ldc_code(str_k),
        ldc_code(str_v),
        ref_code(0xB6, map_put),
        vec![0x57],
        vec![0x2A],
        ldc_code(str_k),
        ref_code(0xB6, map_get),
        ref_code(0xC0, str_class), // checkcast String
        ldc_code(str_v),
        ref_code(0xB6, str_equals),
        vec![0x3C], // istore_1
        vec![0x2A],
        ldc_code(str_k),
        ref_code(0xB6, map_contains),
        vec![0x3D], // istore_2
        vec![0x2A],
        ref_code(0xB6, map_size),
        vec![0x3E], // istore_3
        vec![0x1B, 0x1C, 0x60, 0x1D, 0x60, 0xAC],
    ]);

    // arrays_switch_probe()I -> 151 (see test assertions)
    let mut arr_code: Vec<u8> = cat(&[
        bipush(3),
        vec![0xBC, 10], // newarray int
        vec![0x4B],
        vec![0x2A, 0x03],
        bipush(7),
        vec![0x4F], // iastore
        vec![0x2A, 0x04],
        bipush(9),
        vec![0x4F],
        vec![0x2A, 0x03, 0x2E], // aload_0, iconst_0, iaload
        vec![0x3C],
        vec![0x2A, 0x04, 0x2E],
        vec![0x3D],
        vec![0x2A, 0xBE], // arraylength
        vec![0x3E],
        vec![0x03],
        istore_n(4),
        vec![0x1B], // iload_1 (switch key = 7)
    ]);
    let switch_pc = arr_code.len();
    arr_code.push(0xAA);
    let padding = (4 - ((switch_pc + 1) % 4)) % 4;
    arr_code.extend(vec![0_u8; padding]);
    let default_slot = arr_code.len();
    push_i32(&mut arr_code, 0);
    push_i32(&mut arr_code, 7);
    push_i32(&mut arr_code, 8);
    let off7_slot = arr_code.len();
    push_i32(&mut arr_code, 0);
    let off8_slot = arr_code.len();
    push_i32(&mut arr_code, 0);
    let case7_pos = arr_code.len();
    arr_code.extend(cat(&[bipush(100), istore_n(4)]));
    let goto7_pos = arr_code.len();
    arr_code.extend([0xA7, 0, 0]);
    let case8_pos = arr_code.len();
    arr_code.extend(cat(&[bipush(10), istore_n(4)]));
    let goto8_pos = arr_code.len();
    arr_code.extend([0xA7, 0, 0]);
    let default_pos = arr_code.len();
    arr_code.extend(cat(&[bipush(1), istore_n(4)]));
    let switch_end = arr_code.len();
    patch_i32(&mut arr_code, default_slot, (default_pos - switch_pc) as i32);
    patch_i32(&mut arr_code, off7_slot, (case7_pos - switch_pc) as i32);
    patch_i32(&mut arr_code, off8_slot, (case8_pos - switch_pc) as i32);
    patch_branch(&mut arr_code, goto7_pos, switch_end);
    patch_branch(&mut arr_code, goto8_pos, switch_end);
    arr_code.extend(cat(&[
        bipush(12),
        vec![0x05, 0x78], // iconst_2, ishl
        bipush(42),
        vec![0x7E], // iand -> 32
        istore_n(5),
        bipush(5),
        vec![0x85], // i2l
        bipush(9),
        vec![0x85],
        vec![0x94], // lcmp -> -1
        istore_n(6),
        vec![0x01], // aconst_null
        ref_code(0xB8, opt_of_nullable),
        ldc_code(fallback),
        ref_code(0xB6, opt_or_else),
        ref_code(0xC0, str_class),
        astore_n(7),
        aload_n(7),
        ldc_code(fallback),
        ref_code(0xB6, str_equals),
        istore_n(8),
    ]));
    arr_code.extend(vec![0x1B]); // iload_1
    for local in [2_u8, 3, 4, 5, 6, 8] {
        arr_code.extend(iload_n(local));
        arr_code.push(0x60);
    }
    arr_code.push(0xAC);

    // mc_probe()I -> 119 (ResourceLocation + BlockPos + CompoundTag)
    let mut mc_code: Vec<u8> = cat(&[
        ldc_code(str_demo),
        ldc_code(str_pipe),
        ref_code(0xB8, rl_from),
        astore_n(0),
        aload_n(0),
        ref_code(0xB6, rl_ns),
        ldc_code(str_demo),
        ref_code(0xB6, str_equals),
        istore_n(1),
        aload_n(0),
        ref_code(0xB6, rl_path),
        ldc_code(str_pipe),
        ref_code(0xB6, str_equals),
        istore_n(2),
        aload_n(0),
        ref_code(0xB6, rl_to_string),
        ldc_code(str_demo_pipe),
        ref_code(0xB6, str_equals),
        istore_n(3),
        ref_code(0xBB, bp_class),
        vec![0x59],
        bipush(10),
        bipush(64),
        bipush(-5),
        ref_code(0xB7, bp_init),
        astore_n(4),
        aload_n(4),
        ref_code(0xB6, bp_above),
        ref_code(0xB6, bp_east),
        astore_n(5),
        aload_n(5),
        ref_code(0xB6, bp_get_x),
        istore_n(6),
        aload_n(5),
        ref_code(0xB6, bp_get_y),
        istore_n(7),
        aload_n(5),
        ref_code(0xB6, bp_get_z),
        istore_n(8),
        ref_code(0xBB, tag_class),
        vec![0x59],
        ref_code(0xB7, tag_init),
        astore_n(9),
        aload_n(9),
        ldc_code(str_count),
        bipush(42),
        ref_code(0xB6, tag_put_int),
        aload_n(9),
        ldc_code(str_name),
        ldc_code(str_pipe),
        ref_code(0xB6, tag_put_string),
        aload_n(9),
        ldc_code(str_flag),
        vec![0x04],
        ref_code(0xB6, tag_put_bool),
        aload_n(9),
        ldc_code(str_count),
        ref_code(0xB6, tag_get_int),
        istore_n(10),
        aload_n(9),
        ldc_code(str_name),
        ref_code(0xB6, tag_get_string),
        ldc_code(str_pipe),
        ref_code(0xB6, str_equals),
        istore_n(11),
        aload_n(9),
        ldc_code(str_flag),
        ref_code(0xB6, tag_get_bool),
        istore_n(12),
        aload_n(9),
        ldc_code(str_nope),
        ref_code(0xB6, tag_contains),
        istore_n(13),
        aload_n(9),
        ldc_code(str_count),
        ref_code(0xB6, tag_contains),
        istore_n(14),
        aload_n(9),
        ldc_code(str_count),
        ref_code(0xB6, tag_remove),
        aload_n(9),
        ldc_code(str_count),
        ref_code(0xB6, tag_contains),
        istore_n(15),
    ]);
    mc_code.extend(vec![0x15, 1]);
    for local in [2_u8, 3, 6, 7, 8, 10, 11, 12, 13, 14, 15] {
        mc_code.extend(iload_n(local));
        mc_code.push(0x60);
    }
    mc_code.push(0xAC);

    // item_probe()I: setCount(5), grow(2), shrink(1) -> 6
    let item_body = cat(&[
        ref_code(0xBB, item_class),
        vec![0x59],
        ref_code(0xB7, item_init),
        vec![0x4B],
        vec![0x2A],
        bipush(5),
        ref_code(0xB6, item_set_count),
        vec![0x2A, 0x05],
        ref_code(0xB6, item_grow),
        vec![0x2A, 0x04],
        ref_code(0xB6, item_shrink),
        vec![0x2A],
        ref_code(0xB6, item_get_count),
        vec![0xAC],
    ]);

    // double_generic(D)D: exercises generic dload/dstore (0x18/0x39), dconst_0, dadd, dreturn
    let double_body = vec![
        0x18, 0x00, // dload 0
        0x0E, // dconst_0
        0x63, // dadd
        0x39, 0x00, // dstore 0
        0x18, 0x00, // dload 0
        0xAF, // dreturn
    ];

    let missing_body = cat(&[ref_code(0xB8, missing_go), vec![0xAC]]);

    build_class(
        &mut cp,
        "mod/Probe",
        vec![
            MethodSpec { name: "sb_hash", descriptor: "()I", max_stack: 3, max_locals: 1, code: sb_body },
            MethodSpec { name: "sb_equals", descriptor: "()Z", max_stack: 3, max_locals: 1, code: sb_equals_body },
            MethodSpec { name: "concat", descriptor: "(II)Ljava/lang/String;", max_stack: 2, max_locals: 2, code: concat_body },
            MethodSpec { name: "list_count", descriptor: "()I", max_stack: 3, max_locals: 3, code: list_code },
            MethodSpec { name: "map_probe", descriptor: "()I", max_stack: 3, max_locals: 4, code: map_body },
            MethodSpec { name: "arrays_switch_probe", descriptor: "()I", max_stack: 4, max_locals: 9, code: arr_code },
            MethodSpec { name: "mc_probe", descriptor: "()I", max_stack: 3, max_locals: 16, code: mc_code },
            MethodSpec { name: "item_probe", descriptor: "()I", max_stack: 2, max_locals: 1, code: item_body },
            MethodSpec { name: "double_generic", descriptor: "(D)D", max_stack: 2, max_locals: 1, code: double_body },
            MethodSpec { name: "missing", descriptor: "()I", max_stack: 1, max_locals: 0, code: missing_body },
        ],
        vec![(concat_handle, vec![recipe])],
    )
}

// ---------- proofs ----------

#[test]
fn mod_shims_execute_real_javac_grade_bytecode() {
    let mut loader = ModClassLoader::new();
    let shim_count = register_default_mod_shims(&mut loader);
    println!("registered shims: {shim_count}");
    assert!(shim_count >= 100, "shim count: {shim_count}");
    assert!(loader.registered_shim_keys().iter().any(|key| {
        key.0 == "java/lang/StringBuilder"
            && key.1 == "append"
            && key.2 == "(Ljava/lang/String;)Ljava/lang/StringBuilder;"
    }));

    loader.define_class_bytes(&probe_bytes()).expect("define Probe");
    let probe = loader.loaded_class("mod/Probe").expect("probe loaded");
    assert_eq!(probe.bootstrap_methods.len(), 1);
    assert_eq!(probe.bootstrap_methods[0].arguments.len(), 1);

    let mut rt = McRuntime::new();
    let call = |loader: &mut ModClassLoader,
                rt: &mut McRuntime,
                name: &str,
                descriptor: &str,
                args: &[JValue]| {
        loader
            .invoke_static("mod/Probe", name, descriptor, args, rt)
            .unwrap_or_else(|err| panic!("probe call {name}{descriptor}: {err}"))
    };

    // 1. StringBuilder + String.equals + exact Java hashCode.
    assert_eq!(call(&mut loader, &mut rt, "sb_hash", "()I", &[]), Some(JValue::I32(-1_133_948_840)));
    assert_eq!(call(&mut loader, &mut rt, "sb_equals", "()Z", &[]), Some(JValue::I32(1)));

    // 2. invokedynamic StringConcatFactory: "pos=" + 3 + ":" + 4.
    let concat = call(&mut loader, &mut rt, "concat", "(II)Ljava/lang/String;", &[JValue::I32(3), JValue::I32(4)]);
    match concat {
        Some(JValue::Ref(handle)) => {
            assert_eq!(rt.heap.java_string(handle), Ok("pos=3:4"));
        }
        other => panic!("concat result: {other:?}"),
    }

    // 3. ArrayList add/iterate (List/Iterator) = 6; HashMap put/get/contains/size = 3.
    assert_eq!(call(&mut loader, &mut rt, "list_count", "()I", &[]), Some(JValue::I32(6)));
    assert_eq!(call(&mut loader, &mut rt, "map_probe", "()I", &[]), Some(JValue::I32(3)));

    // 4. newarray/iaload/iastore/arraylength + tableswitch + ishl/iand + lcmp + Optional.
    assert_eq!(
        call(&mut loader, &mut rt, "arrays_switch_probe", "()I", &[]),
        Some(JValue::I32(151))
    );

    // 5. ResourceLocation + BlockPos.above().east() + CompoundTag = 119; ItemStack = 6.
    assert_eq!(call(&mut loader, &mut rt, "mc_probe", "()I", &[]), Some(JValue::I32(119)));
    assert_eq!(call(&mut loader, &mut rt, "item_probe", "()I", &[]), Some(JValue::I32(6)));

    // Generic dload/dstore (u8 index), dconst_0, dadd, dreturn.
    assert_eq!(
        call(&mut loader, &mut rt, "double_generic", "(D)D", &[JValue::F64(2.5)]),
        Some(JValue::F64(2.5))
    );

    // 6. Negative control: unregistered external method fails closed.
    let missing = loader.invoke_static("mod/Probe", "missing", "()I", &[], &mut rt);
    assert!(
        matches!(missing, Err(ClassLoadError::MethodNotFound(_))),
        "missing: {missing:?}"
    );
}

#[test]
fn load_classes_batch_counts_ok_and_skipped() {
    let mut loader = ModClassLoader::new();
    assert!(register_default_mod_shims(&mut loader) >= 100);
    let bytes = probe_bytes();
    let (ok, skipped) = loader.load_classes_batch(&[bytes.clone(), b"junk".to_vec(), bytes]);
    assert_eq!((ok, skipped), (2, 1));
}
