use super::*;
use crate::mod_shims::test_support::*;
use crate::classloader::ModClassLoader;
use crate::mc_thunks::McRuntime;

fn stream_probe_bytes() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let list_class = cp.class("java/util/ArrayList");
    let list_init = cp.methodref("java/util/ArrayList", "<init>", "()V");
    let list_add = cp.methodref(
        "java/util/ArrayList",
        "add",
        "(Ljava/lang/Object;)Z",
    );
    let list_stream = cp.methodref(
        "java/util/ArrayList",
        "stream",
        "()Ljava/util/stream/Stream;",
    );
    let list_get = cp.interface_methodref(
        "java/util/List",
        "get",
        "(I)Ljava/lang/Object;",
    );
    let list_iface_class = cp.class("java/util/List");
    let integer_class = cp.class("java/lang/Integer");
    let integer_value_of = cp.methodref(
        "java/lang/Integer",
        "valueOf",
        "(I)Ljava/lang/Integer;",
    );
    let integer_int_value = cp.methodref("java/lang/Integer", "intValue", "()I");
    let stream_map = cp.methodref(
        "java/util/stream/Stream",
        "map",
        "(Ljava/util/function/Function;)Ljava/util/stream/Stream;",
    );
    let stream_filter = cp.methodref(
        "java/util/stream/Stream",
        "filter",
        "(Ljava/util/function/Predicate;)Ljava/util/stream/Stream;",
    );
    let stream_collect = cp.methodref(
        "java/util/stream/Stream",
        "collect",
        "(Ljava/util/stream/Collector;)Ljava/lang/Object;",
    );
    let collectors_to_list = cp.methodref(
        "java/util/stream/Collectors",
        "toList",
        "()Ljava/util/stream/Collector;",
    );
    let collectors_joining = cp.methodref(
        "java/util/stream/Collectors",
        "joining",
        "(Ljava/lang/CharSequence;)Ljava/util/stream/Collector;",
    );
    let string_concat = cp.methodref(
        "java/lang/String",
        "concat",
        "(Ljava/lang/String;)Ljava/lang/String;",
    );
    let str_bang = cp.string("!");
    let str_comma = cp.string(",");
    let str_a = cp.string("a");
    let str_b = cp.string("b");
    let lambdameta = cp.methodref(
        "java/lang/invoke/LambdaMetafactory",
        "metafactory",
        "(Ljava/lang/invoke/MethodHandles$Lookup;Ljava/lang/String;Ljava/lang/invoke/MethodType;Ljava/lang/invoke/MethodType;Ljava/lang/invoke/MethodHandle;Ljava/lang/invoke/MethodType;)Ljava/lang/invoke/CallSite;",
    );
    let lambda_meta_handle = cp.method_handle(6, lambdameta);
    let interface_obj_obj = cp.method_type("(Ljava/lang/Object;)Ljava/lang/Object;");
    let interface_obj_z = cp.method_type("(Ljava/lang/Object;)Z");
    let double_target = cp.methodref(
        "demo/StreamProbe",
        "lambda$double",
        "(Ljava/lang/Integer;)Ljava/lang/Integer;",
    );
    let double_handle = cp.method_handle(6, double_target);
    let double_type = cp.method_type("(Ljava/lang/Integer;)Ljava/lang/Integer;");
    let gt4_target = cp.methodref(
        "demo/StreamProbe",
        "lambda$gt4",
        "(Ljava/lang/Integer;)Z",
    );
    let gt4_handle = cp.method_handle(6, gt4_target);
    let gt4_type = cp.method_type("(Ljava/lang/Integer;)Z");
    let bang_target = cp.methodref(
        "demo/StreamProbe",
        "lambda$bang",
        "(Ljava/lang/String;)Ljava/lang/String;",
    );
    let bang_handle = cp.method_handle(6, bang_target);
    let bang_type = cp.method_type("(Ljava/lang/String;)Ljava/lang/String;");
    let map_nat = cp.nat("apply", "()Ljava/util/function/Function;");
    let map_idy = cp.push(Cp::InvokeDynamic(0, map_nat));
    let filter_nat = cp.nat("test", "()Ljava/util/function/Predicate;");
    let filter_idy = cp.push(Cp::InvokeDynamic(1, filter_nat));
    let bang_nat = cp.nat("apply", "()Ljava/util/function/Function;");
    let bang_idy = cp.push(Cp::InvokeDynamic(2, bang_nat));

    let lambda_double = cat(&[
        vec![0x2A],
        ref_code(0xB6, integer_int_value),
        vec![0x05, 0x68], // iconst_2, imul
        ref_code(0xB8, integer_value_of),
        vec![0xB0],
    ]);
    let mut lambda_gt4 = cat(&[
        vec![0x2A],
        ref_code(0xB6, integer_int_value),
        vec![0x07], // iconst_4
    ]);
    let branch_pc = lambda_gt4.len();
    lambda_gt4.extend([0xA4, 0, 0]); // if_icmple
    lambda_gt4.extend([0x04, 0xAC]); // iconst_1, ireturn
    let false_pc = lambda_gt4.len();
    lambda_gt4.extend([0x03, 0xAC]); // iconst_0, ireturn
    let offset = (false_pc as i32 - branch_pc as i32) as i16;
    lambda_gt4[branch_pc + 1] = (offset >> 8) as u8;
    lambda_gt4[branch_pc + 2] = (offset & 0xFF) as u8;
    let lambda_bang = cat(&[
        vec![0x2A],
        ldc_code(str_bang),
        ref_code(0xB6, string_concat),
        vec![0xB0],
    ]);

    let mut probe = cat(&[
        ref_code(0xBB, list_class),
        vec![0x59],
        ref_code(0xB7, list_init),
        vec![0x4B], // astore_0
    ]);
    for value in 1..=4_i32 {
        probe.extend(cat(&[
            vec![0x2A],
            if value <= 5 {
                vec![0x03 + value as u8]
            } else {
                vec![0x10, value as u8]
            },
            ref_code(0xB8, integer_value_of),
            ref_code(0xB6, list_add),
            vec![0x57],
        ]));
    }
    probe.extend(cat(&[
        vec![0x2A],
        ref_code(0xB6, list_stream),
        invokedy_code(map_idy),
        ref_code(0xB6, stream_map),
        invokedy_code(filter_idy),
        ref_code(0xB6, stream_filter),
        ref_code(0xB8, collectors_to_list),
        ref_code(0xB6, stream_collect),
        ref_code(0xC0, list_iface_class),
        vec![0x4C], // astore_1
        vec![0x2B, 0x03],
        iface_code(list_get, 2),
        ref_code(0xC0, integer_class),
        ref_code(0xB6, integer_int_value),
        vec![0x2B, 0x04],
        iface_code(list_get, 2),
        ref_code(0xC0, integer_class),
        ref_code(0xB6, integer_int_value),
        vec![0x60, 0xAC],
    ]));

    let probe_join = cat(&[
        ref_code(0xBB, list_class),
        vec![0x59],
        ref_code(0xB7, list_init),
        vec![0x4B],
        vec![0x2A],
        ldc_code(str_a),
        ref_code(0xB6, list_add),
        vec![0x57],
        vec![0x2A],
        ldc_code(str_b),
        ref_code(0xB6, list_add),
        vec![0x57],
        vec![0x2A],
        ref_code(0xB6, list_stream),
        invokedy_code(bang_idy),
        ref_code(0xB6, stream_map),
        ldc_code(str_comma),
        ref_code(0xB8, collectors_joining),
        ref_code(0xB6, stream_collect),
        vec![0xB0],
    ]);

    build_class(
        &mut cp,
        "demo/StreamProbe",
        "java/lang/Object",
        Vec::new(),
        vec![
            MethodSpec {
                access: 0x0009,
                name: "lambda$double",
                descriptor: "(Ljava/lang/Integer;)Ljava/lang/Integer;",
                max_stack: 2,
                max_locals: 1,
                code: lambda_double,
            },
            MethodSpec {
                access: 0x0009,
                name: "lambda$gt4",
                descriptor: "(Ljava/lang/Integer;)Z",
                max_stack: 2,
                max_locals: 1,
                code: lambda_gt4,
            },
            MethodSpec {
                access: 0x0009,
                name: "lambda$bang",
                descriptor: "(Ljava/lang/String;)Ljava/lang/String;",
                max_stack: 2,
                max_locals: 1,
                code: lambda_bang,
            },
            MethodSpec {
                access: 0x0009,
                name: "probe",
                descriptor: "()I",
                max_stack: 5,
                max_locals: 2,
                code: probe,
            },
            MethodSpec {
                access: 0x0009,
                name: "probeJoin",
                descriptor: "()Ljava/lang/String;",
                max_stack: 4,
                max_locals: 1,
                code: probe_join,
            },
        ],
        vec![
            (
                lambda_meta_handle,
                vec![interface_obj_obj, double_handle, double_type],
            ),
            (
                lambda_meta_handle,
                vec![interface_obj_z, gt4_handle, gt4_type],
            ),
            (
                lambda_meta_handle,
                vec![interface_obj_obj, bang_handle, bang_type],
            ),
        ],
    )
}

#[test]
fn stream_map_filter_collect_runs_real_bytecode_lambdas() {
    let mut loader = ModClassLoader::new();
    register_default_mod_shims(&mut loader);
    loader
        .define_class_bytes(&stream_probe_bytes())
        .expect("define demo/StreamProbe");
    let mut rt = McRuntime::new();
    let sum = loader
        .invoke_static("demo/StreamProbe", "probe", "()I", &[], &mut rt)
        .expect("probe stream sum");
    // [1,2,3,4] -> map *2 => [2,4,6,8] -> filter >4 => [6,8] -> sum 14.
    assert_eq!(sum, Some(JValue::I32(14)));
    let joined = loader
        .invoke_static("demo/StreamProbe", "probeJoin", "()Ljava/lang/String;", &[], &mut rt)
        .expect("probe stream join");
    assert_eq!(str_value(&rt, joined), "a!,b!");
}
