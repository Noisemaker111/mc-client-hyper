use super::{ShimState, is_null_value, lock, recv_handle, set_object_prop};
use super::components::component_style;
use crate::classloader::{ClassLoadError, ModClassLoader};
use crate::heap::JValue;
use crate::mc_thunks::McRuntime;
use std::sync::{Arc, Mutex};

const OWNER: &str = "net/minecraft/network/chat/MutableComponent";
const CHAT_FORMATTING: &str = "net/minecraft/ChatFormatting";

const WITH_STYLE_FMT_DESC: &str =
    "(Lnet/minecraft/ChatFormatting;)Lnet/minecraft/network/chat/MutableComponent;";

fn apply_formatting(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    rt: &mut McRuntime,
    args: &[JValue],
) -> Result<Option<JValue>, ClassLoadError> {
    let component = recv_handle(args)?;
    let current = component_style(loader, state, rt, component)?
        .as_ref()
        .filter(|h| !h.is_null())
        .ok_or_else(|| loader.implicit_exception("java/lang/NullPointerException", rt))?;
    let formatting = args.get(1).copied().unwrap_or(JValue::Null);
    let fmt_handle = formatting
        .as_ref()
        .ok_or_else(|| loader.implicit_exception("java/lang/NullPointerException", rt))?;
    if fmt_handle.is_null() {
        return Err(loader.implicit_exception("java/lang/NullPointerException", rt));
    }

    // Let the installed game decide reset, decorations and named colors.
    // Never hold the state mutex across Java execution.
    let format = if rt.heap.class_id_of(fmt_handle)
        == Some(crate::classloader::SHIM_CLASS_CHAT_FORMATTING)
    {
        let name = lock(state)
            .components.chat_formattings
            .get(&fmt_handle.0)
            .map(|(name, _)| name.clone())
            .ok_or_else(|| "unknown formatting handle".to_owned())?;
        loader.ensure_initialized(CHAT_FORMATTING, rt)?;
        loader
            .get_static(CHAT_FORMATTING, &name)
            .filter(|v| !is_null_value(*v))
            .ok_or_else(|| ClassLoadError::FieldNotFound(format!("{CHAT_FORMATTING}.{name}")))?
    } else {
        formatting
    };
    let handle = format
        .as_ref()
        .ok_or_else(|| "missing formatting".to_owned())?;
    if !loader.is_instance_of_name(handle, CHAT_FORMATTING, rt) {
        return Err("expected ChatFormatting".to_owned().into());
    }
    let merged = loader
        .invoke_virtual(
            current,
            "applyFormat",
            "(Lnet/minecraft/ChatFormatting;)Lnet/minecraft/network/chat/Style;",
            &[format],
            rt,
        )?
        .filter(|v| !is_null_value(*v))
        .ok_or_else(|| "Style.applyFormat returned no style".to_owned())?;
    let mut st = lock(state);
    set_object_prop(&mut st, component, "style", merged);
    Ok(Some(JValue::Ref(component)))
}

pub(super) fn register(
    loader: &mut ModClassLoader,
    state: &Arc<Mutex<ShimState>>,
    count: &mut usize,
) {
    super::reg_ctx(
        loader,
        state,
        count,
        OWNER,
        "withStyle",
        WITH_STYLE_FMT_DESC,
        apply_formatting,
    );
    super::reg_ctx(
        loader,
        state,
        count,
        OWNER,
        "setStyle",
        "(Lnet/minecraft/network/chat/Style;)Lnet/minecraft/network/chat/MutableComponent;",
        |loader, state, rt, args| {
            let component = recv_handle(args)?;
            let style = *args
                .get(1)
                .ok_or_else(|| "missing Style argument".to_owned())?;
            if !is_null_value(style)
                && !style.as_ref().is_some_and(|h| {
                    loader.is_instance_of_name(h, "net/minecraft/network/chat/Style", rt)
                })
            {
                return Err("expected Style".to_owned().into());
            }
            set_object_prop(&mut lock(state), component, "style", style);
            Ok(Some(JValue::Ref(component)))
        },
    );
}

#[cfg(test)]
mod tests {
    use super::super::{oracle_source, register_default_mod_shims};
    use super::*;
    use crate::platform_loader::PlatformClassIndex;
    use std::{fs, path::PathBuf, process::Command};

    #[test]
    fn unknown_style_provider_does_not_invent_an_empty_style() {
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let mut rt = McRuntime::new();
        let arg = JValue::Ref(rt.heap.alloc_string("text"));
        let text = loader
            .invoke_static(
                "net/minecraft/network/chat/Component",
                "literal",
                "(Ljava/lang/String;)Lnet/minecraft/network/chat/MutableComponent;",
                &[arg],
                &mut rt,
            )
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap();
        assert!(
            loader
                .invoke_virtual(
                    text,
                    "getStyle",
                    "()Lnet/minecraft/network/chat/Style;",
                    &[],
                    &mut rt
                )
                .is_err()
        );
        assert!(loader.invoke_virtual(text,"setStyle","(Lnet/minecraft/network/chat/Style;)Lnet/minecraft/network/chat/MutableComponent;",&[arg],&mut rt).is_err());
    }

    #[test]
    #[ignore = "requires MCHYPER_JDK, MMT_ROOT and a verified MCHYPER_CONSTRUCTOR_RUN"]
    fn formatting_matches_selected_game() {
        let home = PathBuf::from(std::env::var_os("MCHYPER_JDK").unwrap());
        let root = PathBuf::from(std::env::var_os("MCHYPER_CONSTRUCTOR_RUN").unwrap());
        let paths = |file: &str| {
            fs::read_to_string(root.join(file))
                .unwrap()
                .lines()
                .map(|row| PathBuf::from(row.split_once('\t').unwrap().1))
                .collect::<Vec<_>>()
        };
        let game = paths("declarations.tsv");
        let libs = paths("libraries.tsv");
        let dir = std::env::temp_dir().join(format!(
            "mch-format-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        fs::write(
            dir.join("FormattingCalls.java"),
            oracle_source("FormattingCalls"),
        )
        .unwrap();
        let cp = std::env::join_paths(
            [&dir].into_iter().chain(game.iter()).chain(
                libs.iter()
                    .filter(|p| p.extension().is_some_and(|e| e == "jar")),
            ),
        )
        .unwrap();
        let run = |bin: &str, args: &[&str]| {
            let out = Command::new(
                home.join("bin")
                    .join(format!("{bin}{}", std::env::consts::EXE_SUFFIX)),
            )
            .current_dir(&dir)
            .arg("-cp")
            .arg(&cp)
            .args(args)
            .output()
            .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap()
        };
        run("javac", &["-proc:none", "FormattingCalls.java"]);
        let java = run("java", &["FormattingCalls"]);
        let stock: i32 = java.lines().last().unwrap().parse().unwrap();
        assert_eq!(stock, 0xffaa00);
        let mut loader = ModClassLoader::new();
        register_default_mod_shims(&mut loader);
        let game = Arc::new(PlatformClassIndex::from_jars(game));
        loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(libs)));
        loader.set_enum_index(game.clone());
        for name in fs::read_to_string(root.join("support-classes.txt"))
            .unwrap()
            .lines()
        {
            loader
                .define_class_bytes(&game.load_class_bytes(name).unwrap())
                .unwrap();
        }
        loader
            .define_class_bytes(&fs::read(dir.join("FormattingCalls.class")).unwrap())
            .unwrap();
        fs::remove_dir_all(dir).unwrap();
        loader.capture_platform_init_errors();
        let mut rt = McRuntime::new();
        let value = loader.invoke_static("FormattingCalls", "check", "()I", &[], &mut rt);
        assert!(
            loader.platform_init_errors().is_empty(),
            "{:?}",
            loader.platform_init_errors()
        );
        assert_eq!(value.unwrap(), Some(JValue::I32(stock)));
    }
}
