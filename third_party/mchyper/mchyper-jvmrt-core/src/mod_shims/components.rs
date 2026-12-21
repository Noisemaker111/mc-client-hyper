//! Shims standing in for chat `Component` / `MutableComponent`.

use super::*;

/// Side tables this family keeps in [`ShimState`].
#[derive(Default)]
pub(super) struct State {
    pub(super) components: HashMap<i32, String>,
    pub(super) chat_formattings: HashMap<i32, (String, i32)>,
}

pub(super) fn component_style(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    handle: ObjHandle,
) -> Result<JValue, ClassLoadError> {
    if rt.heap.class_id_of(handle) != Some(SHIM_CLASS_COMPONENT) {
        return Err("expected a lightweight text component".to_owned().into());
    }
    // Explicit setStyle(null) is distinguishable from an untouched component.
    if let Some(style) = lock(state).object_props.get(&handle.0).and_then(|p| p.get("style")).copied() {
        return Ok(style);
    }
    const STYLE: &str = "net/minecraft/network/chat/Style";
    loader.ensure_initialized(STYLE, rt)?;
    loader.get_static(STYLE, "EMPTY").filter(|v| !is_null_value(*v))
        .ok_or_else(|| ClassLoadError::FieldNotFound(format!("{STYLE}.EMPTY")))
}

pub(super) fn alloc_component(rt: &mut McRuntime, text: String, state: &mut ShimState) -> JValue {
    let handle = rt.heap.alloc_instance(SHIM_CLASS_COMPONENT, 1);
    state.components.components.insert(handle.0, text);
    JValue::Ref(handle)
}

pub(super) fn alloc_chat_formatting(
    rt: &mut McRuntime,
    state: &mut ShimState,
    name: &str,
) -> JValue {
    let color = match name {
        "BLACK" => 0,
        "DARK_BLUE" => 0x0000AA,
        "DARK_GREEN" => 0x00AA00,
        "DARK_AQUA" => 0x00AAAA,
        "DARK_RED" => 0xAA0000,
        "DARK_PURPLE" => 0xAA00AA,
        "GOLD" => 0xFFAA00,
        "GRAY" => 0xAAAAAA,
        "DARK_GRAY" => 0x555555,
        "BLUE" => 0x5555FF,
        "GREEN" => 0x55FF55,
        "AQUA" => 0x55FFFF,
        "RED" => 0xFF5555,
        "LIGHT_PURPLE" => 0xFF55FF,
        "YELLOW" => 0xFFFF55,
        "WHITE" => 0xFFFFFF,
        _ => -1,
    };
    let handle = rt.heap.alloc_instance(SHIM_CLASS_CHAT_FORMATTING, 0);
    state.components.chat_formattings.insert(handle.0, (name.to_owned(), color));
    JValue::Ref(handle)
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {

    // Abstract functional interfaces have no fallback implementation.
    // Dispatch concrete receivers and captured lambdas in the loader.

    // ---- Shim Pack #2: Component / MutableComponent ----
    reg(loader, state, count, "net/minecraft/network/chat/Component", "literal", "(Ljava/lang/String;)Lnet/minecraft/network/chat/MutableComponent;", |state, rt, args| {
        let text = str_arg(rt, args, 0)?;
        let mut st = lock(state);
        Ok(Some(alloc_component(rt, text, &mut st)))
    });
    reg(loader, state, count, "net/minecraft/network/chat/Component", "translatable", "(Ljava/lang/String;)Lnet/minecraft/network/chat/MutableComponent;", |state, rt, args| {
        let text = str_arg(rt, args, 0)?;
        let mut st = lock(state);
        Ok(Some(alloc_component(rt, text, &mut st)))
    });
    reg(loader, state, count, "net/minecraft/network/chat/Component", "empty", "()Lnet/minecraft/network/chat/MutableComponent;", |state, rt, _| {
        let mut st = lock(state);
        Ok(Some(alloc_component(rt, String::new(), &mut st)))
    });
    for owner in ["net/minecraft/network/chat/Component", "net/minecraft/network/chat/MutableComponent"] {
        reg(loader, state, count, owner, "getString", "()Ljava/lang/String;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let text = lock(state).components.components.get(&handle.0).cloned().unwrap_or_default();
            Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
        });
        reg(loader, state, count, owner, "append", "(Ljava/lang/Object;)Lnet/minecraft/network/chat/MutableComponent;", |state, rt, args| {
            let handle = recv_handle(args)?;
            let fragment = {
                let st = lock(state);
                stringify(rt, &st, args.get(1).copied().unwrap_or(JValue::Null))
            };
            let mut st = lock(state);
            st.components.components.entry(handle.0).or_default().push_str(&fragment);
            Ok(Some(JValue::Ref(handle)))
        });
    }

    // The lightweight text receiver keeps its own style, but precedence,
    // inheritance and empty-style identity belong to the game's Style.applyTo.
    for owner in ["net/minecraft/network/chat/Component", "net/minecraft/network/chat/MutableComponent"] {
        reg_ctx(loader, state, count, owner, "getStyle", "()Lnet/minecraft/network/chat/Style;", |loader, state, rt, args| {
            component_style(loader, state, rt, recv_handle(args)?).map(Some)
        });
    }
    reg_ctx(loader, state, count, "net/minecraft/network/chat/MutableComponent", "withStyle",
        "(Lnet/minecraft/network/chat/Style;)Lnet/minecraft/network/chat/MutableComponent;", |loader, state, rt, args| {
            let handle = recv_handle(args)?;
            let current = component_style(loader, state, rt, handle)?;
            let overlay = args[1].as_ref().filter(|h| !h.is_null())
                .ok_or_else(|| loader.implicit_exception("java/lang/NullPointerException", rt))?;
            let merged = loader.invoke_virtual(overlay, "applyTo",
                "(Lnet/minecraft/network/chat/Style;)Lnet/minecraft/network/chat/Style;", &[current], rt)?
                .ok_or("Style.applyTo returned void".to_owned())?;
            set_object_prop(&mut lock(state), handle, "style", merged);
            Ok(Some(JValue::Ref(handle)))
        });

    for owner in ["net/minecraft/network/chat/Component", "net/minecraft/network/chat/MutableComponent"] {
        loader.restrict_shim_receiver(owner, &["getStyle", "setStyle", "withStyle"], SHIM_CLASS_COMPONENT);
    }
    reg(loader, state, count, "net/minecraft/network/chat/Component", "getVisualOrderText", "()Lnet/minecraft/util/FormattedCharSequence;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let text = lock(state).components.components.get(&handle.0).cloned().unwrap_or_default();
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
    });
    reg(loader, state, count, "net/minecraft/network/chat/MutableComponent", "getVisualOrderText", "()Lnet/minecraft/util/FormattedCharSequence;", |state, rt, args| {
        let handle = recv_handle(args)?;
        let text = lock(state).components.components.get(&handle.0).cloned().unwrap_or_default();
        Ok(Some(JValue::Ref(rt.heap.alloc_string(text))))
    });
}
