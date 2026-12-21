use super::*;
use crate::mod_shims::test_support::*;
use crate::classloader::ModClassLoader;
use crate::mc_thunks::McRuntime;

fn enum_probe_bytes() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let self_class = cp.class("demo/Color");
    let enum_init = cp.methodref("java/lang/Enum", "<init>", "(Ljava/lang/String;I)V");
    let own_init = cp.methodref("demo/Color", "<init>", "(Ljava/lang/String;I)V");
    let red_field = cp.fieldref("demo/Color", "RED", "Ldemo/Color;");
    let green_field = cp.fieldref("demo/Color", "GREEN", "Ldemo/Color;");
    let str_red = cp.string("RED");
    let str_green = cp.string("GREEN");
    let enum_value_of = cp.methodref(
        "java/lang/Enum",
        "valueOf",
        "(Ljava/lang/Class;Ljava/lang/String;)Ljava/lang/Enum;",
    );
    let enum_name = cp.methodref("java/lang/Enum", "name", "()Ljava/lang/String;");
    let class_get_name = cp.methodref("java/lang/Class", "getName", "()Ljava/lang/String;");
    let class_get_simple = cp.methodref("java/lang/Class", "getSimpleName", "()Ljava/lang/String;");
    let class_self = cp.class("demo/Color");
    let ctor = cat(&[
        vec![0x2A, 0x2B, 0x1C],
        ref_code(0xB7, enum_init),
        vec![0xB1],
    ]);
    let make = |field: u16, label: u16, ordinal: u8| -> Vec<u8> {
        cat(&[
            ref_code(0xBB, self_class),
            vec![0x59],
            ldc_code(label),
            vec![0x03 + ordinal],
            ref_code(0xB7, own_init),
            ref_code(0xB3, field),
        ])
    };
    let mut clinit = make(red_field, str_red, 0);
    clinit.extend(make(green_field, str_green, 1));
    clinit.push(0xB1);
    let probe = cat(&[
        ldc_code(class_self),
        ldc_code(str_green),
        ref_code(0xB8, enum_value_of),
        ref_code(0xB6, enum_name),
        vec![0xB0],
    ]);
    let class_name = cat(&[
        ldc_code(class_self),
        ref_code(0xB6, class_get_name),
        vec![0xB0],
    ]);
    let simple_name = cat(&[
        ldc_code(class_self),
        ref_code(0xB6, class_get_simple),
        vec![0xB0],
    ]);
    build_class(
        &mut cp,
        "demo/Color",
        "java/lang/Enum",
        vec![
            FieldSpec {
                access: 0x0009,
                name: "RED",
                descriptor: "Ldemo/Color;",
            },
            FieldSpec {
                access: 0x0009,
                name: "GREEN",
                descriptor: "Ldemo/Color;",
            },
        ],
        vec![
            MethodSpec {
                access: 0x0001,
                name: "<init>",
                descriptor: "(Ljava/lang/String;I)V",
                max_stack: 3,
                max_locals: 3,
                code: ctor,
            },
            MethodSpec {
                access: 0x0008,
                name: "<clinit>",
                descriptor: "()V",
                max_stack: 4,
                max_locals: 0,
                code: clinit,
            },
            MethodSpec {
                access: 0x0009,
                name: "probe",
                descriptor: "()Ljava/lang/String;",
                max_stack: 3,
                max_locals: 0,
                code: probe,
            },
            MethodSpec {
                access: 0x0009,
                name: "className",
                descriptor: "()Ljava/lang/String;",
                max_stack: 1,
                max_locals: 0,
                code: class_name,
            },
            MethodSpec {
                access: 0x0009,
                name: "simpleName",
                descriptor: "()Ljava/lang/String;",
                max_stack: 1,
                max_locals: 0,
                code: simple_name,
            },
        ],
        Vec::new(),
    )
}

fn record_probe_bytes() -> Vec<u8> {
    let mut cp = CpBuilder::new();
    let record_class = cp.class("demo/Rec");
    let record_init = cp.methodref("java/lang/Record", "<init>", "()V");
    let x_field = cp.fieldref("demo/Rec", "x", "I");
    let object_methods = cp.methodref(
        "java/lang/runtime/ObjectMethods",
        "bootstrap",
        "(Ljava/lang/invoke/MethodHandles$Lookup;Ljava/lang/String;Ljava/lang/invoke/TypeDescriptor;Ljava/lang/Class;Ljava/lang/String;[Ljava/lang/invoke/MethodHandle;)Ljava/lang/Object;",
    );
    let object_methods_handle = cp.method_handle(6, object_methods);
    let names = cp.string("x");
    let to_string_nat = cp.nat("toString", "(Ldemo/Rec;)Ljava/lang/String;");
    let to_string_idy = cp.push(Cp::InvokeDynamic(0, to_string_nat));
    let hash_nat = cp.nat("hashCode", "(Ldemo/Rec;)I");
    let hash_idy = cp.push(Cp::InvokeDynamic(0, hash_nat));
    let equals_nat = cp.nat("equals", "(Ldemo/Rec;Ljava/lang/Object;)Z");
    let equals_idy = cp.push(Cp::InvokeDynamic(0, equals_nat));
    let ctor = cat(&[
        vec![0x2A],
        ref_code(0xB7, record_init),
        vec![0x2A, 0x1B],
        ref_code(0xB5, x_field),
        vec![0xB1],
    ]);
    let to_string = cat(&[
        vec![0x2A],
        invokedy_code(to_string_idy),
        vec![0xB0],
    ]);
    let hash = cat(&[vec![0x2A], invokedy_code(hash_idy), vec![0xAC]]);
    let equals = cat(&[
        vec![0x2A, 0x2B],
        invokedy_code(equals_idy),
        vec![0xAC],
    ]);
    build_class(
        &mut cp,
        "demo/Rec",
        "java/lang/Record",
        vec![FieldSpec {
            access: 0x0001,
            name: "x",
            descriptor: "I",
        }],
        vec![
            MethodSpec {
                access: 0x0001,
                name: "<init>",
                descriptor: "(I)V",
                max_stack: 2,
                max_locals: 2,
                code: ctor,
            },
            MethodSpec {
                access: 0x0001,
                name: "toString",
                descriptor: "()Ljava/lang/String;",
                max_stack: 2,
                max_locals: 1,
                code: to_string,
            },
            MethodSpec {
                access: 0x0001,
                name: "hashCode",
                descriptor: "()I",
                max_stack: 2,
                max_locals: 1,
                code: hash,
            },
            MethodSpec {
                access: 0x0001,
                name: "equals",
                descriptor: "(Ljava/lang/Object;)Z",
                max_stack: 3,
                max_locals: 2,
                code: equals,
            },
        ],
        vec![(object_methods_handle, vec![record_class, names])],
    )
}

#[test]
fn record_character_enum_and_class_shims_work() {
    let mut loader = ModClassLoader::new();
    register_default_mod_shims(&mut loader);
    loader
        .define_class_bytes(&enum_probe_bytes())
        .expect("define demo/Color");
    loader
        .define_class_bytes(&record_probe_bytes())
        .expect("define demo/Rec");
    let mut rt = McRuntime::new();

    call_shim(
        &mut loader,
        &mut rt,
        "java/lang/Record",
        "<init>",
        "()V",
        &[],
    );

    let char_a = call_shim(
        &mut loader,
        &mut rt,
        "java/lang/Character",
        "valueOf",
        "(C)Ljava/lang/Character;",
        &[JValue::I32(65)],
    );
    let char_code = call_shim(
        &mut loader,
        &mut rt,
        "java/lang/Character",
        "charValue",
        "()C",
        &[char_a.expect("char handle")],
    );
    assert_eq!(char_code, Some(JValue::I32(65)));
    assert_eq!(
        call_shim(
            &mut loader,
            &mut rt,
            "java/lang/Character",
            "isDigit",
            "(I)Z",
            &[JValue::I32(55)],
        ),
        Some(JValue::I32(1))
    );

    let enum_value = loader
        .invoke_static("demo/Color", "probe", "()Ljava/lang/String;", &[], &mut rt)
        .expect("enum valueOf probe");
    assert_eq!(str_value(&rt, enum_value), "GREEN");
    let class_name = loader
        .invoke_static("demo/Color", "className", "()Ljava/lang/String;", &[], &mut rt)
        .expect("class name probe");
    assert_eq!(str_value(&rt, class_name), "demo.Color");
    let simple_name = loader
        .invoke_static("demo/Color", "simpleName", "()Ljava/lang/String;", &[], &mut rt)
        .expect("simple name probe");
    assert_eq!(str_value(&rt, simple_name), "Color");

    let first = JValue::Ref(loader.new_instance("demo/Rec", &mut rt).expect("rec 1"));
    loader
        .invoke_virtual(first.as_ref().expect("handle"), "<init>", "(I)V", &[JValue::I32(7)], &mut rt)
        .expect("init rec 1");
    let second = JValue::Ref(loader.new_instance("demo/Rec", &mut rt).expect("rec 2"));
    loader
        .invoke_virtual(second.as_ref().expect("handle"), "<init>", "(I)V", &[JValue::I32(7)], &mut rt)
        .expect("init rec 2");
    let third = JValue::Ref(loader.new_instance("demo/Rec", &mut rt).expect("rec 3"));
    loader
        .invoke_virtual(third.as_ref().expect("handle"), "<init>", "(I)V", &[JValue::I32(8)], &mut rt)
        .expect("init rec 3");
    let text = loader
        .invoke_virtual(first.as_ref().expect("handle"), "toString", "()Ljava/lang/String;", &[], &mut rt)
        .expect("record toString");
    assert_eq!(str_value(&rt, text), "Rec[x=7]");
    let hash = loader
        .invoke_virtual(first.as_ref().expect("handle"), "hashCode", "()I", &[], &mut rt)
        .expect("record hashCode");
    assert_eq!(hash, Some(JValue::I32(7)));
    let equal_same = loader
        .invoke_virtual(
            first.as_ref().expect("handle"),
            "equals",
            "(Ljava/lang/Object;)Z",
            &[second],
            &mut rt,
        )
        .expect("record equals same");
    assert_eq!(equal_same, Some(JValue::I32(1)));
    let equal_diff = loader
        .invoke_virtual(
            first.as_ref().expect("handle"),
            "equals",
            "(Ljava/lang/Object;)Z",
            &[third],
            &mut rt,
        )
        .expect("record equals diff");
    assert_eq!(equal_diff, Some(JValue::I32(0)));
}
