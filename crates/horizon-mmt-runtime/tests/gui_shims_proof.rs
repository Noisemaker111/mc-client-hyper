//! Wave 3-1 proof: Cranelift-compiled bytecode driving GUI/slot/widget hooks,
//! strict item conservation, EditBox/Button/tooltip rendering into
//! `RenderFramePlan`, and JEI/EMI exclusion zones + recipe lookup.

use std::collections::HashSet;

use horizon_mmt_aot::compile_ir_jit_with_hooks;
use horizon_mmt_render::GuiDrawCmd;
use horizon_mmt_runtime::gui_shims::{
    gui_host_hook_ptrs, gui_host_hooks, pack_item, AbstractContainerMenu, ContainerScreenRuntime,
    GuiGraphicsRecorder, GuiHostState, IModPlugin, ItemStack, RecipeCategory, RecipeEntry,
    RecipeViewerKind, RecipeViewerRegistry, Rect2, ScreenEvent, HOOK_GUI_BLIT_SPRITE,
    HOOK_GUI_BUTTON_ADD, HOOK_GUI_CHAR_TYPED, HOOK_GUI_JEI_CATEGORY, HOOK_GUI_JEI_EXCLUSION_ADD,
    HOOK_GUI_JEI_IS_EXCLUDED, HOOK_GUI_JEI_LOOKUP, HOOK_GUI_JEI_RECIPE, HOOK_GUI_MOUSE_PRESSED,
    HOOK_GUI_POSE_POP, HOOK_GUI_POSE_PUSH, HOOK_GUI_POSE_SCALE, HOOK_GUI_POSE_TRANSLATE,
    HOOK_GUI_RENDER_ITEM, HOOK_GUI_RENDER_TOOLTIP, HOOK_GUI_SCREEN_INIT, HOOK_GUI_SCREEN_RENDER,
    HOOK_GUI_SLOT_CLICK_LEFT, HOOK_GUI_SLOT_CLICK_RIGHT, HOOK_GUI_SLOT_SET,
    HOOK_GUI_SLOT_SHIFT_CLICK, HOOK_GUI_TOTAL_ITEMS, KEY_BACKSPACE, KEY_DELETE, KEY_HOME, KEY_LEFT,
    KEY_RIGHT, MOD_CONTROL, MOD_SHIFT,
};
use horizon_mmt_runtime::host_abi::pack_xy;
use mchyper_core::ShapeHash;
use mchyper_ir::{IrFunc, IrInst, IrOp, IrType, IrValue};

fn push_const(func: &mut IrFunc, block: u32, value: i32) -> IrValue {
    let v = func.alloc_value();
    assert!(func.push_inst(
        block,
        IrInst::new(Some(v), IrType::I32, IrOp::ConstI32(value)),
    ));
    v
}

fn push_call(func: &mut IrFunc, block: u32, hook: u32, arg0: IrValue, arg1: IrValue) -> IrValue {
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

/// Real Cranelift-compiled bytecode: seeds container slots via host hooks,
/// performs left-click pickup/place and a shift-click across regions,
/// adds widgets, presses a button by mouse hit-test, types into an EditBox,
/// renders tooltip/item/sprite under a translated+scaled pose, registers
/// JEI category/recipe/exclusion data, and returns live native values.
#[test]
fn cranelift_bytecode_drives_gui_slot_widget_and_jei_hooks() {
    let mut state = GuiHostState::with_chest(7, 9, 3);
    let dirt = state.intern_string("minecraft:dirt");
    let stone = state.intern_string("minecraft:stone");
    let label = state.intern_string("Apply");
    let tooltip = state.intern_string("Press to apply");
    let sprite = state.intern_string("mod:gui/panel");
    let category = state.intern_string("mod:crushing");
    let recipe_id = state.intern_string("mod:crush_stone");
    let stone_item_for_lookup = state.intern_string("minecraft:stone");

    let mut func = IrFunc::new("gui_mod_tick", IrType::I32, ShapeHash::new([0x61; 8]));
    let entry = func.add_block();
    let zero = push_const(&mut func, entry, 0);

    // Screen 176x166 init.
    let init_xy = push_const(&mut func, entry, pack_xy(176, 166));
    let _ = push_call(&mut func, entry, HOOK_GUI_SCREEN_INIT, init_xy, zero);

    // Seed: slot0 = 32 dirt, slot1 = 10 dirt, slot9 = 5 stone (container region).
    let s0 = push_const(&mut func, entry, 0);
    let dirt32 = push_const(&mut func, entry, pack_item(dirt, 32));
    let _ = push_call(&mut func, entry, HOOK_GUI_SLOT_SET, s0, dirt32);
    let s1 = push_const(&mut func, entry, 1);
    let dirt10 = push_const(&mut func, entry, pack_item(dirt, 10));
    let _ = push_call(&mut func, entry, HOOK_GUI_SLOT_SET, s1, dirt10);
    let s9 = push_const(&mut func, entry, 9);
    let stone5 = push_const(&mut func, entry, pack_item(stone, 5));
    let _ = push_call(&mut func, entry, HOOK_GUI_SLOT_SET, s9, stone5);
    let total0 = push_call(&mut func, entry, HOOK_GUI_TOTAL_ITEMS, zero, zero);

    // Left-click slot0: pick up 32 dirt onto the cursor.
    let pick = push_call(&mut func, entry, HOOK_GUI_SLOT_CLICK_LEFT, s0, zero);
    // Left-click empty slot2: place all 32.
    let s2 = push_const(&mut func, entry, 2);
    let place = push_call(&mut func, entry, HOOK_GUI_SLOT_CLICK_LEFT, s2, zero);
    // Shift-click slot2: move 32 dirt into the player region.
    let shift = push_call(&mut func, entry, HOOK_GUI_SLOT_SHIFT_CLICK, s2, zero);
    // Right-click slot1 (10 dirt, empty cursor): pick up half = 5.
    let right_pick = push_call(&mut func, entry, HOOK_GUI_SLOT_CLICK_RIGHT, s1, zero);
    // Right-click empty slot3: place exactly 1.
    let s3 = push_const(&mut func, entry, 3);
    let right_place = push_call(&mut func, entry, HOOK_GUI_SLOT_CLICK_RIGHT, s3, zero);
    let total1 = push_call(&mut func, entry, HOOK_GUI_TOTAL_ITEMS, zero, zero);

    // Widgets: button at (20,140) 80x20, edit box at (20,120).
    let btn_xy = push_const(&mut func, entry, pack_xy(20, 140));
    let btn_wh = push_const(&mut func, entry, pack_xy(80, 20));
    let _btn_id = push_call(&mut func, entry, HOOK_GUI_BUTTON_ADD, btn_xy, btn_wh);
    let eb_xy = push_const(&mut func, entry, pack_xy(20, 110));
    let eb_wh = push_const(&mut func, entry, pack_xy(120, 20));
    let eb_id = push_call(&mut func, entry, 1111, eb_xy, eb_wh); // HOOK_GUI_EDITBOX_ADD
                                                                 // Type "Hi" into the edit box (hook focuses it).
    let h_code = push_const(&mut func, entry, 'H' as i32);
    let _ = push_call(&mut func, entry, HOOK_GUI_CHAR_TYPED, eb_id, h_code);
    let i_code = push_const(&mut func, entry, 'i' as i32);
    let edit_len = push_call(&mut func, entry, HOOK_GUI_CHAR_TYPED, eb_id, i_code);

    // Mouse-press the button at (60,150) -> hit widget id returned.
    let mouse_xy = push_const(&mut func, entry, pack_xy(60, 150));
    let btn0 = push_const(&mut func, entry, 0);
    let hit = push_call(&mut func, entry, HOOK_GUI_MOUSE_PRESSED, mouse_xy, btn0);

    // Pose: push, translate (10,5), scale 2x, then tooltip + item + sprite.
    let _ = push_call(&mut func, entry, HOOK_GUI_POSE_PUSH, zero, zero);
    let tr = push_const(&mut func, entry, pack_xy(10, 5));
    let _ = push_call(&mut func, entry, HOOK_GUI_POSE_TRANSLATE, tr, zero);
    let sx = push_const(&mut func, entry, 2000);
    let sy = push_const(&mut func, entry, 2000);
    let _ = push_call(&mut func, entry, HOOK_GUI_POSE_SCALE, sx, sy);
    let tip_xy = push_const(&mut func, entry, pack_xy(100, 60));
    let tip_h = push_const(&mut func, entry, tooltip);
    let _ = push_call(&mut func, entry, HOOK_GUI_RENDER_TOOLTIP, tip_h, tip_xy);
    let item_xy = push_const(&mut func, entry, pack_xy(8, 8));
    let stone_h = push_const(&mut func, entry, stone);
    let _ = push_call(&mut func, entry, HOOK_GUI_RENDER_ITEM, stone_h, item_xy);
    let spr_h = push_const(&mut func, entry, sprite);
    let _ = push_call(&mut func, entry, HOOK_GUI_BLIT_SPRITE, spr_h, item_xy);
    let label_xy = push_const(&mut func, entry, pack_xy(24, 24));
    let label_h = push_const(&mut func, entry, label);
    let _str_w = push_call(&mut func, entry, 1128, label_h, label_xy); // HOOK_GUI_DRAW_STRING
    let _ = push_call(&mut func, entry, HOOK_GUI_POSE_POP, zero, zero);

    // JEI: category + recipe (inputs are seeded natively below; the hook
    // recipe carries empty ingredients, lookup is asserted via registry).
    let cat_h = push_const(&mut func, entry, category);
    let cat_idx = push_call(&mut func, entry, HOOK_GUI_JEI_CATEGORY, cat_h, zero);
    let rec_h = push_const(&mut func, entry, recipe_id);
    let _ = push_call(&mut func, entry, HOOK_GUI_JEI_RECIPE, cat_idx, rec_h);
    // Exclusion zone at (0,150) size 176x16; point (10,155) inside -> 1.
    let ex_xy = push_const(&mut func, entry, pack_xy(0, 150));
    let ex_wh = push_const(&mut func, entry, pack_xy(176, 16));
    let _ = push_call(&mut func, entry, HOOK_GUI_JEI_EXCLUSION_ADD, ex_xy, ex_wh);
    let ex_pt = push_const(&mut func, entry, pack_xy(10, 155));
    let excluded = push_call(&mut func, entry, HOOK_GUI_JEI_IS_EXCLUDED, ex_pt, zero);
    let stone_lookup_v = push_const(&mut func, entry, stone_item_for_lookup);
    let _ = push_call(
        &mut func,
        entry,
        HOOK_GUI_JEI_LOOKUP,
        stone_lookup_v,
        zero,
    );

    // Screen render clears + re-records the live screen; run it last.
    let rendered = push_call(&mut func, entry, HOOK_GUI_SCREEN_RENDER, zero, zero);

    // Native return: total0(47) + pick(32) + place(32) + shift(32) +
    // right_pick(5) + right_place(1) + total1(47) + edit_len(2) + hit(1) +
    // cat_idx(1) + excluded(1) -- rendered verified via state below.
    let mut acc = total0;
    for term in [
        pick,
        place,
        shift,
        right_pick,
        right_place,
        total1,
        edit_len,
        hit,
        cat_idx,
        excluded,
    ] {
        let next = func.alloc_value();
        assert!(func.push_inst(
            entry,
            IrInst::new(Some(next), IrType::I32, IrOp::Add(acc, term)),
        ));
        acc = next;
    }
    let _ = rendered;
    assert!(func.push_inst(entry, IrInst::new(None, IrType::Void, IrOp::Ret(acc))));
    func.verify().expect("IR verifies");

    let compiled = compile_ir_jit_with_hooks(&func, 0, gui_host_hook_ptrs())
        .expect("Cranelift compiles GUI hook IR");
    assert!(compiled.machine_code_bytes > 0);
    let ret = compiled
        .call_ctx_0(state.as_ctx_ptr())
        .expect("execute native Cranelift GUI code");
    // 47 + 32 + 32 + 32 + 5 + 1 + 47 + 2 + 1 + 1 + 1 = 201
    assert_eq!(ret, 201, "Cranelift native return value");

    // Conservation: 47 items before == 47 after, per item id too.
    let menu = &state.screen.menu;
    assert_eq!(menu.total_items(), 47);
    assert_eq!(menu.total_of("minecraft:dirt"), 42);
    assert_eq!(menu.total_of("minecraft:stone"), 5);
    assert!(menu.verify_conservation(47));

    // Slot outcomes: dirt moved slot0 -> slot2 -> player region (slot 27).
    assert!(menu.get_slot(0).expect("slot0").stack.is_none());
    assert!(menu.get_slot(2).expect("slot2").stack.is_none());
    assert_eq!(
        menu.get_slot(27)
            .expect("player slot 27")
            .stack
            .as_ref()
            .expect("dirt in player region")
            .count,
        32
    );
    // Right-click half-pickup left 5 in slot1, placed 1 in slot3, 4 carried.
    assert_eq!(menu.get_slot(1).unwrap().stack.as_ref().unwrap().count, 5);
    assert_eq!(menu.get_slot(3).unwrap().stack.as_ref().unwrap().count, 1);
    assert_eq!(menu.carried.as_ref().expect("carried").count, 4);

    // Widgets: button pressed once by the mouse hit-test, edit box holds "Hi".
    assert_eq!(state.screen.button(1).expect("button widget").presses, 1);
    assert_eq!(state.screen.edit_box(2).expect("edit box").value(), "Hi");

    // JEI registry populated from native code.
    assert_eq!(state.registry.categories.len(), 1);
    assert_eq!(state.registry.categories[0].uid, "mod:crushing");
    assert_eq!(state.registry.recipes.len(), 1);
    assert_eq!(state.registry.recipes[0].id, "mod:crush_stone");
    assert!(state.registry.is_excluded("*", 10, 155));
    assert!(!state.registry.is_excluded("*", 10, 100));

    // SCREEN_RENDER recorded the live screen into the recorder/frame plan:
    // background rect + slot items + widget draws + carried stack.
    assert!(state.recorder.len() >= 5);
    let plan = state.recorder.to_frame_plan(1);
    assert!(
        plan.gui_pass.iter().any(
            |c| matches!(c, GuiDrawCmd::ItemStack { item_id, .. } if item_id == "minecraft:dirt")
        ),
        "rendered plan must contain slot item draws: {:?}",
        plan.gui_pass
    );
    assert!(
        plan.gui_pass
            .iter()
            .any(|c| matches!(c, GuiDrawCmd::Text(t) if t.text == "Hi")),
        "rendered plan must contain edit-box text: {:?}",
        plan.gui_pass
    );
}

/// Pure-Rust slot machine: left swap/merge, right half/place-one, shift-click
/// partial merge respecting the 64 cap — every step conserves the total.
#[test]
fn slot_clicks_conserve_items_across_all_modes() {
    let mut menu = AbstractContainerMenu::chest(1, 9, 1);
    menu.set_slot(0, Some(ItemStack::new("minecraft:dirt", 32)))
        .unwrap();
    menu.set_slot(1, Some(ItemStack::new("minecraft:dirt", 10)))
        .unwrap();
    menu.set_slot(2, Some(ItemStack::new("minecraft:stone", 7)))
        .unwrap();
    // Player region slot 36 (hotbar end): 60 dirt, near the cap.
    menu.set_slot(36, Some(ItemStack::new("minecraft:dirt", 60)))
        .unwrap();
    let before = menu.total_items();
    assert_eq!(before, 109);

    // Left-click pickup, then merge into slot1 (10 + 32 = 42).
    assert_eq!(menu.click_left(0).unwrap(), 32);
    assert!(menu.verify_conservation(before));
    assert_eq!(menu.click_left(1).unwrap(), 32);
    assert_eq!(menu.get_slot(1).unwrap().stack.as_ref().unwrap().count, 42);
    assert!(menu.verify_conservation(before));

    // Left-click on a different item swaps stacks whole.
    menu.click_left(2).unwrap(); // carried = 7 stone
    assert_eq!(menu.click_left(1).unwrap(), 7);
    assert_eq!(
        menu.get_slot(1).unwrap().stack.as_ref().unwrap().item_id,
        "minecraft:stone"
    );
    assert_eq!(menu.carried.as_ref().unwrap().item_id, "minecraft:dirt");
    assert_eq!(menu.carried.as_ref().unwrap().count, 42);
    assert!(menu.verify_conservation(before));
    // Park the carried dirt back into slot0, then clear the cursor.
    menu.click_left(0).unwrap();
    assert!(menu.carried.is_none());

    // Right-click pickup: ceil(7/2) = 4 stone to cursor, 3 stay.
    assert_eq!(menu.click_right(1).unwrap(), 4);
    assert_eq!(menu.get_slot(1).unwrap().stack.as_ref().unwrap().count, 3);
    // Right-click place-one into empty slot4.
    assert_eq!(menu.click_right(4).unwrap(), 1);
    assert_eq!(menu.get_slot(4).unwrap().stack.as_ref().unwrap().count, 1);
    assert_eq!(menu.carried.as_ref().unwrap().count, 3);
    assert!(menu.verify_conservation(before));
    // Right-click a different item (slot0 dirt) with stone carried: no-op.
    assert_eq!(menu.click_right(0).unwrap(), 0);
    assert!(menu.verify_conservation(before));
    // Drop carried stone into slot5 with a left-click.
    menu.click_left(5).unwrap();

    // Shift-click slot0 (42 dirt after the swap sequence above): merges 4
    // into hotbar slot36 (60 -> 64), remaining 38 go to player slot 9.
    assert_eq!(menu.shift_click(0).unwrap(), 42);
    assert_eq!(menu.get_slot(36).unwrap().stack.as_ref().unwrap().count, 64);
    assert_eq!(menu.get_slot(9).unwrap().stack.as_ref().unwrap().count, 38);
    assert!(menu.get_slot(0).unwrap().stack.is_none());
    assert!(menu.verify_conservation(before));

    // Output-only slots refuse shift-in but allow shift-out.
    let mut menu2 = AbstractContainerMenu::flat(2, 4);
    menu2
        .set_slot(0, Some(ItemStack::new("mod:out", 3)))
        .unwrap();
    menu2.slots[3].output_only = true;
    menu2.slots[1].region = 1;
    menu2.slots[2].region = 1;
    menu2.slots[3].region = 1;
    let before2 = menu2.total_items();
    assert_eq!(menu2.shift_click(0).unwrap(), 3);
    assert!(menu2.slots[1].stack.is_some());
    assert!(
        menu2.slots[3].stack.is_none(),
        "output slot must refuse placement"
    );
    assert!(menu2.verify_conservation(before2));

    // Invalid indices error instead of panicking.
    assert!(menu.click_left(999).is_err());
    assert!(menu.shift_click(999).is_err());
}

/// EditBox editing (typing, cursor, selection, clipboard, word jumps),
/// Button/Checkbox dispatch, and tooltip+pose rendering into RenderFramePlan.
#[test]
fn editbox_button_and_tooltip_render_into_frame_plan() {
    let mut screen = ContainerScreenRuntime::new(AbstractContainerMenu::chest(3, 9, 3));
    screen.dispatch(ScreenEvent::Init {
        width: 200,
        height: 180,
    });
    let edit_id = screen.add_edit_box(20, 20, 140, 20);
    let btn_id = screen.add_button("Save", 20, 60, 80, 20);
    let cb_id = screen.add_checkbox("Enabled", 20, 90);

    // Click into the edit box, then type "hello world".
    assert!(screen.dispatch(ScreenEvent::MouseButtonPressed {
        x: 24,
        y: 30,
        button: 0,
        modifiers: 0,
    }));
    assert_eq!(screen.focused_widget, Some(edit_id));
    for ch in "hello world".chars() {
        assert!(screen.dispatch(ScreenEvent::CharTyped { ch }));
    }
    let edit = screen.edit_box(edit_id).expect("edit box");
    assert_eq!(edit.value(), "hello world");
    assert_eq!(edit.cursor_pos(), 11);

    // Backspace twice, Home, insert 'H', End.
    screen.dispatch(ScreenEvent::KeyPressed {
        key: KEY_BACKSPACE,
        scancode: 0,
        modifiers: 0,
    });
    screen.dispatch(ScreenEvent::KeyPressed {
        key: KEY_BACKSPACE,
        scancode: 0,
        modifiers: 0,
    });
    assert_eq!(screen.edit_box(edit_id).unwrap().value(), "hello wor");
    screen.dispatch(ScreenEvent::KeyPressed {
        key: KEY_HOME,
        scancode: 0,
        modifiers: 0,
    });
    screen.dispatch(ScreenEvent::CharTyped { ch: 'H' });
    assert_eq!(screen.edit_box(edit_id).unwrap().value(), "Hhello wor");

    // Ctrl+A selects all, Ctrl+C copies, Delete clears via selection.
    screen.dispatch(ScreenEvent::KeyPressed {
        key: 65,
        scancode: 0,
        modifiers: MOD_CONTROL,
    });
    assert!(screen.edit_box(edit_id).unwrap().has_selection());
    screen.dispatch(ScreenEvent::KeyPressed {
        key: 67,
        scancode: 0,
        modifiers: MOD_CONTROL,
    });
    assert_eq!(screen.edit_box(edit_id).unwrap().clipboard, "Hhello wor");
    screen.dispatch(ScreenEvent::KeyPressed {
        key: KEY_DELETE,
        scancode: 0,
        modifiers: 0,
    });
    assert_eq!(screen.edit_box(edit_id).unwrap().value(), "");
    // Ctrl+V pastes it back; cursor lands at the end.
    screen.dispatch(ScreenEvent::KeyPressed {
        key: 86,
        scancode: 0,
        modifiers: MOD_CONTROL,
    });
    assert_eq!(screen.edit_box(edit_id).unwrap().value(), "Hhello wor");

    // Left arrow, then shift+Right extends selection by one char.
    screen.dispatch(ScreenEvent::KeyPressed {
        key: KEY_LEFT,
        scancode: 0,
        modifiers: 0,
    });
    screen.dispatch(ScreenEvent::KeyPressed {
        key: KEY_RIGHT,
        scancode: 0,
        modifiers: MOD_SHIFT,
    });
    let edit = screen.edit_box(edit_id).unwrap();
    assert_eq!(edit.selected_text(), "r");

    // Button click records a press and takes focus; checkbox toggles.
    assert!(screen.dispatch(ScreenEvent::MouseButtonPressed {
        x: 30,
        y: 70,
        button: 0,
        modifiers: 0,
    }));
    assert_eq!(screen.button(btn_id).unwrap().presses, 1);
    assert!(screen.dispatch(ScreenEvent::MouseButtonPressed {
        x: 30,
        y: 100,
        button: 0,
        modifiers: 0,
    }));
    assert!(screen.checkbox(cb_id).unwrap().selected);
    // Clicking empty space drops focus.
    screen.dispatch(ScreenEvent::MouseButtonPressed {
        x: 190,
        y: 170,
        button: 0,
        modifiers: 0,
    });
    assert_eq!(screen.focused_widget, None);

    // Rendered screen carries box text/button label into a RenderFramePlan;
    // a recorder tooltip under a pose lands transformed in the same pass.
    let plan = screen.render_frame_plan(9);
    assert!(
        plan.gui_pass
            .iter()
            .any(|c| matches!(c, GuiDrawCmd::Text(t) if t.text == "Save")),
        "button label must render: {:?}",
        plan.gui_pass
    );
    assert!(
        plan.gui_pass
            .iter()
            .any(|c| matches!(c, GuiDrawCmd::Text(t) if t.text == "Hhello wor")),
        "edit-box text must render: {:?}",
        plan.gui_pass
    );

    let mut recorder = GuiGraphicsRecorder::new();
    recorder.pose().push_pose();
    recorder.pose().translate(10.0, 5.0);
    recorder.pose().scale(2.0, 2.0);
    recorder.render_tooltip(["line one", "line two"], 100, 60);
    recorder.render_item("minecraft:dirt", 3, 8, 8);
    recorder.pose().pop_pose();
    recorder.render_tooltip(["plain"], 1, 2);
    let mut plan = recorder.to_frame_plan(10);
    assert!(matches!(
        &plan.gui_pass[0],
        GuiDrawCmd::Tooltip { lines, mouse_x: 210, mouse_y: 125 }
            if lines.len() == 2 && lines[0] == "line one"
    ));
    assert!(matches!(
        &plan.gui_pass[1],
        GuiDrawCmd::ItemStack { item_id, count: 3, x: 26, y: 21 }
            if item_id == "minecraft:dirt"
    ));
    assert!(matches!(
        &plan.gui_pass[2],
        GuiDrawCmd::Tooltip {
            mouse_x: 1,
            mouse_y: 2,
            ..
        }
    ));
    // fillGradient + blit ride the same recorder.
    recorder.fill_gradient(0, 0, 10, 10, 0xFFFF_FFFF, 0xFF00_0000);
    recorder.blit_sprite("mod:gui/icon", 3, 4);
    plan = recorder.to_frame_plan(11);
    assert!(matches!(
        &plan.gui_pass[3],
        GuiDrawCmd::Rect(r) if r.gradient_bottom_argb == Some(0xFF00_0000)
    ));
    assert!(matches!(
        &plan.gui_pass[4],
        GuiDrawCmd::Sprite(s) if s.sprite == "mod:gui/icon" && s.x == 3 && s.y == 4
    ));
}

struct TestCrusherPlugin;

impl IModPlugin for TestCrusherPlugin {
    fn mod_id(&self) -> &str {
        "mod"
    }

    fn register(&self, registry: &mut RecipeViewerRegistry) {
        registry
            .register_category(RecipeCategory::new("mod:crushing", "Crushing").with_size(120, 80));
        registry.register_recipe(RecipeEntry::new(
            "mod:crush_stone",
            "mod:crushing",
            vec!["minecraft:stone".to_string()],
            vec!["minecraft:gravel".to_string()],
        ));
        registry.register_recipe(RecipeEntry::new(
            "mod:crush_gravel",
            "mod:crushing",
            vec!["minecraft:gravel".to_string()],
            vec!["minecraft:sand".to_string()],
        ));
        registry.add_exclusion_zone("mod/client/CrusherScreen", Rect2::new(100, 60, 40, 20));
    }
}

/// JEI/EMI registry: plugin registration, category/recipe lookup by
/// ingredient and product, and per-screen exclusion zones with wildcards.
#[test]
fn jei_registry_lookup_and_exclusion_zones() {
    let mut registry = RecipeViewerRegistry::jei();
    registry.register_plugin(&TestCrusherPlugin);
    assert_eq!(registry.plugins, vec!["mod".to_string()]);
    assert_eq!(registry.kind, RecipeViewerKind::Jei);
    let cat = registry.category("mod:crushing").expect("category");
    assert_eq!((cat.width, cat.height), (120, 80));
    assert_eq!(registry.recipes_for_category("mod:crushing").len(), 2);

    // Ingredient lookup ("uses stone") and product lookup ("recipes for gravel").
    let uses_stone: Vec<&str> = registry
        .recipes_using_ingredient("minecraft:stone")
        .iter()
        .map(|r| r.id.as_str())
        .collect();
    assert_eq!(uses_stone, vec!["mod:crush_stone"]);
    assert_eq!(
        registry.recipes_producing("minecraft:gravel")[0].id,
        "mod:crush_stone"
    );
    assert_eq!(registry.lookup_count("minecraft:gravel"), 2); // 1 use + 1 product
    assert_eq!(
        registry.recipe("mod:crush_stone").unwrap().inputs,
        vec!["minecraft:stone"]
    );

    // Exclusion zone covers the crusher GUI corner only for its screen class.
    assert!(registry.is_excluded("mod/client/CrusherScreen", 110, 70));
    assert!(!registry.is_excluded("mod/client/CrusherScreen", 10, 10));
    assert!(!registry.is_excluded("minecraft:inventory_screen", 110, 70));
    // Wildcard handler applies everywhere (the hook path uses "*").
    registry.add_exclusion_zone("*", Rect2::new(0, 0, 8, 8));
    assert!(registry.is_excluded("anything/Else", 4, 4));
    assert_eq!(
        registry
            .exclusion_zones_for("mod/client/CrusherScreen")
            .len(),
        2
    );

    // EMI alias is the same registry shape with the Emi kind tag.
    let mut emi: horizon_mmt_runtime::gui_shims::EmiRegistry = RecipeViewerRegistry::emi();
    emi.register_plugin(&TestCrusherPlugin);
    assert_eq!(emi.kind, RecipeViewerKind::Emi);
    assert_eq!(emi.lookup_count("minecraft:stone"), 1);
}

/// The typed dispatch table covers every documented id exactly once and stays
/// disjoint from the `ClientHostAbi` 1000-range table.
#[test]
fn gui_hook_table_is_complete_and_disjoint() {
    let hooks = gui_host_hooks();
    let ids: HashSet<u32> = hooks.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids.len(), hooks.len(), "duplicate hook ids");
    assert!(hooks.len() >= 28);
    for id in &ids {
        assert!((1100..1200).contains(id), "hook {id} outside GUI range");
    }
    let client_ids: HashSet<u32> = horizon_mmt_runtime::host_abi::client_host_hooks()
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert!(ids.is_disjoint(&client_ids));
    // Pointer table mirrors the typed table 1:1.
    let ptrs = gui_host_hook_ptrs();
    assert_eq!(ptrs.len(), hooks.len());
    assert_eq!(ptrs.iter().map(|(id, _)| *id).collect::<HashSet<_>>(), ids);

    // Direct typed calls through the table mutate state like native calls do.
    let mut state = GuiHostState::with_chest(5, 9, 2);
    let dirt = state.intern_string("minecraft:dirt");
    let set_slot = hooks
        .iter()
        .find(|(id, _)| *id == HOOK_GUI_SLOT_SET)
        .expect("slot_set hook")
        .1;
    // SAFETY: ctx is the GuiHostState pointer, per GuiHostState::as_ctx_ptr.
    let total = set_slot(state.as_ctx_ptr(), 0, pack_item(dirt, 16));
    assert_eq!(total, 16);
    assert_eq!(state.hook_invocations[&HOOK_GUI_SLOT_SET], 1);
}
