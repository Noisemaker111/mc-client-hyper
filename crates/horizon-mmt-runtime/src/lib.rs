//! `horizon-mmt-runtime`: `ClientHostAbi` runtime and general structural jar
//! shim-resolver bridging Cranelift-AOT compiled Java mods to Horizon client
//! subsystems (`Level`, `KeyMapping`, `Screen`/`GuiGraphics`, `CustomPacketPayload`,
//! and `horizon-mmt-render`).

pub mod dispatch;
pub mod gui_shims;
pub mod host_abi;
pub mod lifecycle_shims;
mod names;
pub mod shim_resolver;

pub use host_abi::{
    ButtonWidget, CheckboxWidget, ClientHostAbi, CustomPacketEnvelope,
    HOOK_CLIENT_BUTTON_ADD, HOOK_CLIENT_BUTTON_PRESS, HOOK_CLIENT_CHECKBOX_ADD,
    HOOK_CLIENT_CHECKBOX_TOGGLE, HOOK_CLIENT_FONT_WIDTH, HOOK_CLIENT_GUI_BLIT_SPRITE,
    HOOK_CLIENT_GUI_DRAW_STRING, HOOK_CLIENT_GUI_FILL_RECT, HOOK_CLIENT_GUI_RENDER_TOOLTIP,
    HOOK_CLIENT_KEY_CONSUME_CLICK, HOOK_CLIENT_KEY_IS_DOWN, HOOK_CLIENT_KEY_REGISTER,
    HOOK_CLIENT_LEVEL_GET_BLOCK, HOOK_CLIENT_LEVEL_SET_BLOCK, HOOK_CLIENT_LEVEL_SET_CURSOR_Y,
    HOOK_CLIENT_LEVEL_SET_CURSOR_Z, HOOK_CLIENT_MENU_SCREEN_REGISTER, HOOK_CLIENT_PACKET_DISPATCH,
    HOOK_CLIENT_PACKET_REGISTER, HOOK_CLIENT_PACKET_SEND, HOOK_CLIENT_RENDER_BAKED_QUAD,
    HOOK_CLIENT_RENDER_BLOCK_ENTITY, HOOK_CLIENT_RENDER_HAND_ITEM, HOOK_CLIENT_RENDER_TYPE_SELECT,
    HOOK_CLIENT_SCREEN_CLOSE, HOOK_CLIENT_SCREEN_OPEN, KeyMappingState, MenuScreenRegistration,
    ScreenState, client_host_hooks, pack_xy,
};
pub use shim_resolver::{
    ResolvedShim, ShimFamily, ShimResolutionReport, ShimTranscript, classify_shim_ref,
    detect_jar_namespace, resolve_shims_from_jars, write_shims_transcript,
};

#[cfg(test)]
mod tests {
    use std::path::Path;

    use horizon_mmt_aot::compile_ir_jit_with_hooks;
    use horizon_mmt_render::{GuiDrawCmd, HandPassCmd, RenderTypeKind, WorldPassCmd};
    use mchyper_core::{BlockPos, ShapeHash};
    use mchyper_ir::{IrFunc, IrInst, IrOp, IrType, IrValue};
    use mchyper_jvmrt_core::host_abi::{HOOK_WORLD_GET_BLOCK, HOOK_WORLD_SET_BLOCK};

    use super::*;

    fn push_call(
        func: &mut IrFunc,
        block: u32,
        hook: u32,
        arg0: IrValue,
        arg1: IrValue,
    ) -> IrValue {
        let res = func.alloc_value();
        assert!(func.push_inst(
            block,
            IrInst::new(
                Some(res),
                IrType::I32,
                IrOp::CallHost {
                    hook_id: hook,
                    arg0: Some(arg0),
                    arg1: Some(arg1),
                },
            ),
        ));
        res
    }

    fn push_const(func: &mut IrFunc, block: u32, value: i32) -> IrValue {
        let v = func.alloc_value();
        assert!(func.push_inst(
            block,
            IrInst::new(Some(v), IrType::I32, IrOp::ConstI32(value)),
        ));
        v
    }

    /// Real Cranelift JIT-compiled native code executing directly against
    /// `ClientHostAbi` hooks:
    /// 1. Queries & mutates client `Level` block state (`HOOK_WORLD_GET_BLOCK` / `HOOK_WORLD_SET_BLOCK`)
    /// 2. Checks `KeyMapping` down/click state
    /// 3. Registers a `MenuScreens` entry, opens an `AbstractContainerScreen`, adds & presses a `Button`, toggles a `Checkbox`
    /// 4. Emits `GuiGraphics` rect + text + sprite + tooltip (`Font` width returned)
    /// 5. Selects `RenderType::Cutout`, emits a `BakedModel` quad, `BlockEntityRenderer` draw, and held-item hand draw into `horizon-mmt-render`
    /// 6. Sends a C2S `CustomPacketPayload` and dispatches an S2C payload
    #[test]
    fn cranelift_compiled_bytecode_executes_client_host_abi_hooks() {
        let mut abi = ClientHostAbi::new();
        abi.core.selected_pos = BlockPos::new(10, 64, -5);
        abi.set_block(BlockPos::new(10, 64, -5), 42);

        let key_name = abi.intern_string("key.mod.toggle");
        let menu_name = abi.intern_string("mod:config_menu");
        let screen_cls = abi.intern_string("mod/client/ConfigScreen");
        let screen_title = abi.intern_string("Config");
        let text_label = abi.intern_string("Active");
        let sprite_id = abi.intern_string("mod:gui/icon_on");
        let tooltip_str = abi.intern_string("Click to toggle");
        let channel_id = abi.intern_string("mod:sync_state");
        let model_id = abi.intern_string("mod:block/camo_frame");
        let be_type = abi.intern_string("mod:pipe_be");
        let hand_item = abi.intern_string("mod:wrench");

        let mut func = IrFunc::new(
            "client_mod_tick_and_render",
            IrType::I32,
            ShapeHash::new([0xC1; 8]),
        );
        let entry = func.add_block();
        let zero = push_const(&mut func, entry, 0);
        let one = push_const(&mut func, entry, 1);

        // 1. Level read at (10, 64, -5) -> 42, then write 99 at (10, 64, -5)
        let bx = push_const(&mut func, entry, 10);
        let bz = push_const(&mut func, entry, -5);
        let prev_block = push_call(&mut func, entry, HOOK_WORLD_GET_BLOCK, bx, bz);
        let new_state = push_const(&mut func, entry, 99);
        let _old = push_call(&mut func, entry, HOOK_WORLD_SET_BLOCK, bx, new_state);

        // 2. Register KeyMapping (GLFW key 75 = 'K')
        let key_code = push_const(&mut func, entry, 75);
        let key_name_v = push_const(&mut func, entry, key_name);
        let _key_handle = push_call(&mut func, entry, HOOK_CLIENT_KEY_REGISTER, key_code, key_name_v);

        // 3. MenuScreens + Screen + Button + Checkbox
        let menu_v = push_const(&mut func, entry, menu_name);
        let screen_cls_v = push_const(&mut func, entry, screen_cls);
        let _reg = push_call(
            &mut func,
            entry,
            HOOK_CLIENT_MENU_SCREEN_REGISTER,
            menu_v,
            screen_cls_v,
        );
        let title_v = push_const(&mut func, entry, screen_title);
        let container_id = push_const(&mut func, entry, 7);
        let _screen_h = push_call(&mut func, entry, HOOK_CLIENT_SCREEN_OPEN, title_v, container_id);
        let x20 = push_const(&mut func, entry, 20);
        let y40 = push_const(&mut func, entry, 40);
        let btn_h = push_call(&mut func, entry, HOOK_CLIENT_BUTTON_ADD, x20, y40);
        let _presses = push_call(&mut func, entry, HOOK_CLIENT_BUTTON_PRESS, btn_h, zero);
        let cb_h = push_call(&mut func, entry, HOOK_CLIENT_CHECKBOX_ADD, x20, y40);
        let _checked = push_call(&mut func, entry, HOOK_CLIENT_CHECKBOX_TOGGLE, cb_h, zero);

        // 4. GuiGraphics: fill rect, draw string, blit sprite, render tooltip, font width
        let r0 = push_const(&mut func, entry, pack_xy(8, 8));
        let r1 = push_const(&mut func, entry, pack_xy(168, 128));
        let _ = push_call(&mut func, entry, HOOK_CLIENT_GUI_FILL_RECT, r0, r1);
        let text_v = push_const(&mut func, entry, text_label);
        let text_xy = push_const(&mut func, entry, pack_xy(16, 18));
        let font_w = push_call(&mut func, entry, HOOK_CLIENT_GUI_DRAW_STRING, text_v, text_xy);
        let sprite_v = push_const(&mut func, entry, sprite_id);
        let _ = push_call(&mut func, entry, HOOK_CLIENT_GUI_BLIT_SPRITE, sprite_v, text_xy);
        let tip_v = push_const(&mut func, entry, tooltip_str);
        let _ = push_call(&mut func, entry, HOOK_CLIENT_GUI_RENDER_TOOLTIP, tip_v, text_xy);

        // 5. RenderType::Cutout (1) -> BakedModel quad + BlockEntityRenderer + HandPass item
        let _ = push_call(&mut func, entry, HOOK_CLIENT_RENDER_TYPE_SELECT, one, zero);
        let model_v = push_const(&mut func, entry, model_id);
        let neg1 = push_const(&mut func, entry, -1);
        let _ = push_call(&mut func, entry, HOOK_CLIENT_RENDER_BAKED_QUAD, model_v, neg1);
        let be_v = push_const(&mut func, entry, be_type);
        let light = push_const(&mut func, entry, 0x00F0_00F0);
        let _ = push_call(&mut func, entry, HOOK_CLIENT_RENDER_BLOCK_ENTITY, be_v, light);
        let hand_v = push_const(&mut func, entry, hand_item);
        let _ = push_call(&mut func, entry, HOOK_CLIENT_RENDER_HAND_ITEM, hand_v, one);

        // 6. CustomPacketPayload register + send C2S + dispatch S2C
        let chan_v = push_const(&mut func, entry, channel_id);
        let chan_h = push_call(&mut func, entry, HOOK_CLIENT_PACKET_REGISTER, chan_v, zero);
        let payload_c2s = push_const(&mut func, entry, 0x1234);
        let _ = push_call(&mut func, entry, HOOK_CLIENT_PACKET_SEND, chan_h, payload_c2s);
        let payload_s2c = push_const(&mut func, entry, 0x5678);
        let _ = push_call(
            &mut func,
            entry,
            HOOK_CLIENT_PACKET_DISPATCH,
            chan_h,
            payload_s2c,
        );

        // Return prev_block + font_w so we verify live native return value too
        let total = func.alloc_value();
        assert!(func.push_inst(
            entry,
            IrInst::new(Some(total), IrType::I32, IrOp::Add(prev_block, font_w)),
        ));
        assert!(func.push_inst(entry, IrInst::new(None, IrType::Void, IrOp::Ret(total))));
        func.verify().expect("IR verifies");

        let compiled = compile_ir_jit_with_hooks(&func, 0, client_host_hooks())
            .expect("Cranelift compiles ClientHostAbi IR");
        assert!(compiled.machine_code_bytes > 0);

        let ret = compiled
            .call_ctx_0(abi.as_ctx_ptr())
            .expect("execute native Cranelift code");
        // prev_block (42) + font_width("Active" = 6 * 6 = 36) = 78
        assert_eq!(ret, 78);

        // Post-action state assertions across every client subsystem:
        // 1. Level block state mutated from 42 -> 99
        assert_eq!(abi.get_block(BlockPos::new(10, 64, -5)), 99);
        assert_eq!(abi.core.world_mut_calls, 1);

        // 2. KeyMapping registered and interactive
        assert_eq!(abi.key_mappings.len(), 1);
        assert_eq!(abi.key_mappings[0].name, "key.mod.toggle");
        assert_eq!(abi.key_mappings[0].key_code, 75);
        assert!(abi.set_key_down(1, true));
        assert_eq!(host_abi::hook_key_is_down(abi.as_ctx_ptr(), 1, 0), 1);
        assert_eq!(host_abi::hook_key_consume_click(abi.as_ctx_ptr(), 1, 0), 1);
        assert_eq!(host_abi::hook_key_consume_click(abi.as_ctx_ptr(), 1, 0), 0);

        // 3. MenuScreens + Screen + Button + Checkbox
        assert_eq!(abi.menu_screens.len(), 1);
        assert_eq!(abi.menu_screens[0].menu_type, "mod:config_menu");
        let screen = abi.active_screen.as_ref().expect("screen open");
        assert_eq!(screen.title, "Config");
        assert_eq!(screen.container_menu_id, 7);
        assert_eq!(screen.buttons.len(), 1);
        assert_eq!(screen.buttons[0].presses, 1);
        assert_eq!(screen.checkboxes.len(), 1);
        assert!(screen.checkboxes[0].selected);

        // 4. GuiGraphics draw commands emitted into RenderFramePlan
        assert_eq!(abi.render_frame.gui_pass.len(), 4);
        assert!(matches!(abi.render_frame.gui_pass[0], GuiDrawCmd::Rect(_)));
        assert!(matches!(
            &abi.render_frame.gui_pass[1],
            GuiDrawCmd::Text(t) if t.text == "Active"
        ));
        assert!(matches!(
            &abi.render_frame.gui_pass[2],
            GuiDrawCmd::Sprite(s) if s.sprite == "mod:gui/icon_on"
        ));
        assert!(matches!(
            &abi.render_frame.gui_pass[3],
            GuiDrawCmd::Tooltip { lines, .. } if lines == &vec!["Click to toggle".to_string()]
        ));

        // 5. BakedModel + BlockEntityRenderer + HandPass commands emitted into RenderFramePlan
        assert_eq!(abi.render_frame.world_pass.len(), 2);
        assert!(matches!(
            &abi.render_frame.world_pass[0],
            WorldPassCmd::BakedQuad(q) if q.model_id == "mod:block/camo_frame" && q.render_type == RenderTypeKind::Cutout
        ));
        assert!(matches!(
            &abi.render_frame.world_pass[1],
            WorldPassCmd::BlockEntityDraw { block_entity_type, render_type, .. }
                if block_entity_type == "mod:pipe_be" && *render_type == RenderTypeKind::Cutout
        ));
        assert!(abi.render_frame.needs.world_depth);
        assert!(abi.render_frame.needs.entity_spans);
        assert_eq!(abi.render_frame.hand_pass.len(), 1);
        assert!(matches!(
            &abi.render_frame.hand_pass[0],
            HandPassCmd::HeldItemModel { item_id, main_hand: true, .. } if item_id == "mod:wrench"
        ));

        // 6. CustomPacketPayload C2S outbound + S2C inbound dispatch
        assert_eq!(abi.outbound_packets.len(), 1);
        assert_eq!(abi.outbound_packets[0].channel, "mod:sync_state");
        assert_eq!(abi.outbound_packets[0].payload_word, 0x1234);
        assert_eq!(abi.dispatched_inbound_packets.len(), 1);
        assert_eq!(abi.dispatched_inbound_packets[0].payload_word, 0x5678);
    }

    /// General structural jar shim-resolver test on the 3 real ATM10 Tier-1 jars,
    /// writing `.tmp/w1-3-out/shims.json` and asserting 0 divergences against
    /// `fixtures/golden/tier1/shim-transcript.json`.
    #[test]
    fn structural_jar_shim_resolver_matches_tier1_golden_and_writes_output() {
        let mods_dir = std::env::var_os("HORIZON_MMT_TIER1_MODS")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::PathBuf::from(
                    std::env::var_os("USERPROFILE")
                        .or_else(|| std::env::var_os("HOME"))
                        .unwrap_or_default(),
                )
                .join("curseforge/minecraft/Instances/All the Mods 10 - ATM10/mods")
            });
        let jar_bufs = [
            mods_dir.join("elevatorid-neoforge-1.21.1-1.11.4.jar"),
            mods_dir.join("pipez-neoforge-1.21.1-1.2.31.jar"),
            mods_dir.join("torchmaster-neoforge-1.21.1-21.1.13.jar"),
        ];
        let jar_paths = [
            jar_bufs[0].as_path(),
            jar_bufs[1].as_path(),
            jar_bufs[2].as_path(),
        ];
        if !jar_paths.iter().all(|p| p.is_file()) {
            return;
        }

        let report = resolve_shims_from_jars(&jar_paths).expect("resolve Tier-1 shims");
        assert_eq!(report.jars_scanned, 3);
        assert!(report.classes_scanned > 50);

        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root");
        let out_dir = workspace_root.join(".tmp").join("w1-3-out");
        write_shims_transcript(&out_dir, &report.transcript).expect("write .tmp/w1-3-out/shims.json");

        let golden_path = workspace_root
            .join("fixtures")
            .join("golden")
            .join("tier1")
            .join("shim-transcript.json");
        let golden: ShimTranscript =
            serde_json::from_str(&std::fs::read_to_string(&golden_path).unwrap()).unwrap();
        assert_eq!(
            report.transcript.entries, golden.entries,
            "structural shim resolver must match Tier-1 golden transcript with 0 divergences"
        );
    }

    #[test]
    fn classifies_general_client_shim_families_without_mod_names() {
        assert_eq!(
            classify_shim_ref("net/minecraft/client/gui/GuiGraphics"),
            Some(ShimFamily::GuiGraphics)
        );
        assert_eq!(
            classify_shim_ref("net/minecraft/client/resources/model/BakedModel"),
            Some(ShimFamily::BakedModel)
        );
        assert_eq!(
            classify_shim_ref("net/minecraft/client/renderer/blockentity/BlockEntityRenderer"),
            Some(ShimFamily::BlockEntityRenderer)
        );
        assert_eq!(
            classify_shim_ref("net/minecraft/client/KeyMapping"),
            Some(ShimFamily::KeyMapping)
        );
        assert_eq!(
            classify_shim_ref("java/lang/Object"),
            None
        );
    }
}
