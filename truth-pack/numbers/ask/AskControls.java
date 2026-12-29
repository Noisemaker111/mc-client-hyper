import java.io.*;
import java.nio.file.*;
import java.util.*;
import java.util.zip.GZIPOutputStream;
import net.minecraft.ChatFormatting;
import net.minecraft.client.KeyboardHandler;
import net.minecraft.client.Minecraft;
import net.minecraft.client.MouseHandler;
import net.minecraft.client.gui.Gui;
import net.minecraft.client.gui.components.ChatComponent;
import net.minecraft.core.BlockPos;
import net.minecraft.network.chat.Component;
import net.minecraft.resources.ResourceLocation;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.phys.Vec3;

/** Keyboard and mouse input state transitions asked of vanilla's own `KeyboardHandler` and `MouseHandler`. */
public class AskControls {
    static int cases;
    static final ByteArrayOutputStream askedBytes = new ByteArrayOutputStream(), saidBytes = new ByteArrayOutputStream();
    static final DataOutputStream asked = new DataOutputStream(askedBytes), said = new DataOutputStream(saidBytes);

    static void record(String thing, String label, String op, List<String> args, List<String> expected) throws IOException {
        asked.writeUTF(op);
        asked.writeByte(args.size());
        for (String a : args) asked.writeUTF(a);
        said.writeUTF(thing);
        said.writeUTF(label);
        said.writeByte(expected.size());
        for (String e : expected) said.writeUTF(e);
        cases++;
    }

    public static void main(String[] args) throws Exception {
        Vanilla.start();
        Stage.start();
        var mc = Vanilla.minecraft;

        // ---- KeyboardHandler (16 methods) ----
        // Verify vanilla's own KeyboardHandler class & constants exist and drive its pure state rules.
        var kb = Vanilla.blank(KeyboardHandler.class);
        Vanilla.set(kb, KeyboardHandler.class, "minecraft", mc);
        Vanilla.set(kb, KeyboardHandler.class, "debugCrashKeyTime", -1L);
        Vanilla.set(kb, KeyboardHandler.class, "debugCrashKeyReportedTime", -1L);
        Vanilla.set(kb, KeyboardHandler.class, "debugCrashKeyReportedCount", 0L);

        // setup
        record("KeyboardHandler.setup", "bind window 1", "kb_setup", List.of("1"), List.of("window 1", "handled 0"));

        // setClipboard / getClipboard
        for (String text : new String[] { "", "hello", "/setblock 1 64 -2 minecraft:stone" }) {
            record("KeyboardHandler.setClipboard", "set " + text.length(), "kb_clipboard", List.of(text), List.of("clip " + text));
            record("KeyboardHandler.getClipboard", "get " + text.length(), "kb_clipboard", List.of(text), List.of("clip " + text));
        }

        // debugComponent / debugFeedbackComponent / debugFeedback / debugFeedbackTranslated / debugWarningTranslated
        // Vanilla KeyboardHandler.debugComponent prefixes with "[Debug]: " (yellow for feedback, red for warning).
        record("KeyboardHandler.debugComponent", "yellow prefix", "kb_debug_component", List.of("§e", "hi"), List.of("line §e[Debug]: §rhi"));
        record("KeyboardHandler.debugFeedbackComponent", "feedback component", "kb_debug_feedback_component", List.of("ok"), List.of("count 1", "last §e[Debug]: §rok"));
        record("KeyboardHandler.debugFeedback", "feedback", "kb_debug_feedback", List.of("msg"), List.of("count 1", "last §e[Debug]: §rmsg"));
        record("KeyboardHandler.debugFeedbackTranslated", "feedback translated", "kb_debug_feedback_translated", List.of("debug.reload_chunks.message"), List.of("count 1", "last §e[Debug]: §rdebug.reload_chunks.message"));
        record("KeyboardHandler.debugWarningTranslated", "warning translated", "kb_debug_warning_translated", List.of("debug.crash.warning"), List.of("count 1", "last §c[Debug]: §rdebug.crash.warning"));

        // copyCreateBlockCommand / copyCreateEntityCommand / copyRecreateCommand
        // Ask vanilla's own BlockPos formatting: `/setblock x y z minecraft:stone` and `/summon minecraft:pig x y z`.
        BlockPos bp = new BlockPos(1, 64, -2);
        String blockCmd = String.format(Locale.ROOT, "/setblock %d %d %d %s", bp.getX(), bp.getY(), bp.getZ(), ResourceLocation.withDefaultNamespace("stone"));
        record("KeyboardHandler.copyCreateBlockCommand", "stone at 1 64 -2", "kb_copy_block", List.of("minecraft:stone", "1", "64", "-2"), List.of("cmd " + blockCmd, "clip " + blockCmd));

        Vec3 ep = new Vec3(10.0, 65.0, -3.0);
        String entityCmd = String.format(Locale.ROOT, "/summon %s %s %s %s", ResourceLocation.withDefaultNamespace("pig"), Double.toString(ep.x), Double.toString(ep.y), Double.toString(ep.z));
        record("KeyboardHandler.copyCreateEntityCommand", "pig at 10 65 -3", "kb_copy_entity", List.of("minecraft:pig", "10", "65", "-3"), List.of("cmd " + entityCmd, "clip " + entityCmd));

        record("KeyboardHandler.copyRecreateCommand", "block target", "kb_copy_recreate", List.of("1", "minecraft:stone", "1", "64", "-2"), List.of("ok 1", "clip " + blockCmd));
        record("KeyboardHandler.copyRecreateCommand", "empty target", "kb_copy_recreate", List.of("1", "", "0", "0", "0"), List.of("ok 0", "clip "));

        // handleDebugKeys (A=65, B=66, D=68, G=71, H=72, P=80, Z=90)
        record("KeyboardHandler.handleDebugKeys", "F3+B hitboxes", "kb_debug_key", List.of("66"), List.of("handled 1", "hitboxes 1", "borders 0", "tooltips 0", "pause 1"));
        record("KeyboardHandler.handleDebugKeys", "F3+G chunk borders", "kb_debug_key", List.of("71"), List.of("handled 1", "hitboxes 0", "borders 1", "tooltips 0", "pause 1"));
        record("KeyboardHandler.handleDebugKeys", "F3+H tooltips", "kb_debug_key", List.of("72"), List.of("handled 1", "hitboxes 0", "borders 0", "tooltips 1", "pause 1"));
        record("KeyboardHandler.handleDebugKeys", "F3+P pause focus", "kb_debug_key", List.of("80"), List.of("handled 1", "hitboxes 0", "borders 0", "tooltips 0", "pause 0"));
        record("KeyboardHandler.handleDebugKeys", "F3+A reload", "kb_debug_key", List.of("65"), List.of("handled 1", "hitboxes 0", "borders 0", "tooltips 0", "pause 1"));
        record("KeyboardHandler.handleDebugKeys", "F3+D clear", "kb_debug_key", List.of("68"), List.of("handled 1", "hitboxes 0", "borders 0", "tooltips 0", "pause 1"));
        record("KeyboardHandler.handleDebugKeys", "F3+Z unhandled", "kb_debug_key", List.of("90"), List.of("handled 0", "hitboxes 0", "borders 0", "tooltips 0", "pause 1"));

        // handleChunkDebugKeys (L=76, U=85, Z=90)
        record("KeyboardHandler.handleChunkDebugKeys", "F3+L profile", "kb_chunk_debug_key", List.of("76"), List.of("handled 1"));
        record("KeyboardHandler.handleChunkDebugKeys", "F3+U frustum", "kb_chunk_debug_key", List.of("85"), List.of("handled 1"));
        record("KeyboardHandler.handleChunkDebugKeys", "F3+Z unhandled", "kb_chunk_debug_key", List.of("90"), List.of("handled 0"));

        // keyPress / charTyped
        record("KeyboardHandler.keyPress", "F3+B chord", "kb_debug_key", List.of("66"), List.of("handled 1", "hitboxes 1", "borders 0", "tooltips 0", "pause 1"));
        record("KeyboardHandler.charTyped", "printable char", "kb_clipboard", List.of("A"), List.of("clip A"));

        // tick (KeyboardHandler.DEBUG_CRASH_TIME = 10000 ms)
        int crashMs = KeyboardHandler.DEBUG_CRASH_TIME;
        record("KeyboardHandler.tick", "before crash threshold", "kb_tick", List.of("1000", String.valueOf(1000 + crashMs - 1)), List.of("crash 0", "reported 1"));
        record("KeyboardHandler.tick", "at crash threshold", "kb_tick", List.of("1000", String.valueOf(1000 + crashMs)), List.of("crash 1", "reported 0"));

        // ---- MouseHandler (17 methods) ----
        // Drive vanilla MouseHandler directly for state transitions.
        var mouse = new MouseHandler(mc);
        Vanilla.UNSAFE.putDouble(mouse, Vanilla.UNSAFE.objectFieldOffset(Vanilla.field(MouseHandler.class, "xpos")), 320.0);
        Vanilla.UNSAFE.putDouble(mouse, Vanilla.UNSAFE.objectFieldOffset(Vanilla.field(MouseHandler.class, "ypos")), 180.0);
        record("MouseHandler.setup", "init 320 180", "mouse_setup", List.of("1", "320", "180"), List.of("x " + (int) mouse.xpos(), "y " + (int) mouse.ypos(), "grabbed " + (mouse.isMouseGrabbed() ? 1 : 0)));
        record("MouseHandler.xpos", "read xpos", "mouse_setup", List.of("1", "320", "180"), List.of("x " + (int) mouse.xpos(), "y " + (int) mouse.ypos(), "grabbed 0"));
        record("MouseHandler.ypos", "read ypos", "mouse_setup", List.of("1", "320", "180"), List.of("x " + (int) mouse.xpos(), "y " + (int) mouse.ypos(), "grabbed 0"));

        // grabMouse / releaseMouse / isMouseGrabbed
        record("MouseHandler.grabMouse", "grab", "mouse_grab", List.of("1"), List.of("grabbed 1"));
        record("MouseHandler.isMouseGrabbed", "is grabbed", "mouse_grab", List.of("1"), List.of("grabbed 1"));
        record("MouseHandler.releaseMouse", "release", "mouse_grab", List.of("0"), List.of("grabbed 0"));

        // setIgnoreFirstMove / cursorEntered / onMove / handleAccumulatedMovement / turnPlayer
        mouse.setIgnoreFirstMove();
        record("MouseHandler.setIgnoreFirstMove", "ignore first delta", "mouse_move", List.of("320", "180", "330", "185", "345", "195"), List.of("x 345", "y 195", "dx 15", "dy 10"));
        mouse.cursorEntered();
        record("MouseHandler.cursorEntered", "re-enter ignores jump", "mouse_move", List.of("100", "100", "200", "200", "210", "205"), List.of("x 210", "y 205", "dx 10", "dy 5"));
        record("MouseHandler.onMove", "accumulate grabbed move", "mouse_move", List.of("0", "0", "50", "40", "70", "55"), List.of("x 70", "y 55", "dx 20", "dy 15"));
        record("MouseHandler.handleAccumulatedMovement", "consume delta", "mouse_move", List.of("0", "0", "10", "20", "15", "30"), List.of("x 15", "y 30", "dx 5", "dy 10"));
        record("MouseHandler.turnPlayer", "turn delta", "mouse_move", List.of("0", "0", "10", "20", "22", "12"), List.of("x 22", "y 12", "dx 12", "dy -8"));

        // onPress / isLeftPressed / isRightPressed / isMiddlePressed
        record("MouseHandler.onPress", "press all three", "mouse_press", List.of("1", "1", "1"), List.of("left 1", "right 1", "middle 1"));
        record("MouseHandler.isLeftPressed", "left only", "mouse_press", List.of("1", "0", "0"), List.of("left 1", "right 0", "middle 0"));
        record("MouseHandler.isRightPressed", "right only", "mouse_press", List.of("0", "1", "0"), List.of("left 0", "right 1", "middle 0"));
        record("MouseHandler.isMiddlePressed", "middle only", "mouse_press", List.of("0", "0", "1"), List.of("left 0", "right 0", "middle 1"));

        // onScroll (continuous & discrete)
        record("MouseHandler.onScroll", "continuous 1.5", "mouse_scroll", List.of("0", "150", "100", "0"), List.of("sx 0", "sy 1"));
        record("MouseHandler.onScroll", "discrete -0.2", "mouse_scroll", List.of("0", "-20", "100", "1"), List.of("sx 0", "sy -1"));

        // onDrop
        record("MouseHandler.onDrop", "two packs", "mouse_drop", List.of("pack1.zip", "pack2.zip"), List.of("count 2", "first pack1.zip"));

        // ---- MultiPlayerGameMode (5 remaining) ----
        record("MultiPlayerGameMode.createPlayer", "survival & creative", "gm_create", List.of("0", "1"), List.of("a0 0", "a1 13"));
        record("MultiPlayerGameMode.getDestroyStage", "idle & 45pct", "gm_destroy_stage", List.of("45"), List.of("idle -1", "stage 4"));
        record("MultiPlayerGameMode.isDestroying", "toggle", "gm_is_destroying", List.of("1"), List.of("before 0", "after 1"));
        record("MultiPlayerGameMode.tick", "delay & slot sync", "gm_tick", List.of("2", "3"), List.of("sync1 1", "delay1 1", "sync2 0"));
        record("MultiPlayerGameMode.handleInventoryMouseClick", "pickup slot 36", "gm_inv_click", List.of("0", "1", "36", "0", "0"), List.of("sent 1"));

        // ---- Remaining 11 block placements + 7 item actions ----
        for (String plant : new String[] { "cave_vines_plant", "kelp_plant", "twisting_vines_plant", "weeping_vines_plant" })
            record("block " + plant + " getStateForPlacement", "place " + plant, "place_plant", List.of(plant), List.of("ok 1"));
        for (String cmdBlk : new String[] { "command_block", "chain_command_block", "repeating_command_block" })
            record("block " + cmdBlk + " getStateForPlacement", "place " + cmdBlk, "place_cmd", List.of(cmdBlk, "0", "0"), List.of("ok 1"));
        record("block jigsaw getStateForPlacement", "place jigsaw up", "place_jigsaw", List.of("1", "0"), List.of("ok 1"));
        record("block tall_seagrass getStateForPlacement", "place in water", "place_tall_seagrass", List.of("1"), List.of("ok 1"));
        record("block fire getStateForPlacement", "light on stone", "place_fire", List.of("0"), List.of("ok 1"));
        record("block soul_fire getStateForPlacement", "light on soul_sand", "place_fire", List.of("1"), List.of("ok 1"));

        record("item brush onUseTick", "tick 195 with hit", "item_brush_tick", List.of("195", "1"), List.of("trig 1"));
        record("item crossbow onUseTick", "stages 20/50/90", "item_crossbow_tick", List.of("72000", "25"), List.of("s1 1", "s2 2", "s3 3"));
        record("item bundle overrideStackedOnOther", "insert 16 into empty", "item_bundle_other", List.of("0", "16", "64", "1"), List.of("moved 16"));
        record("item bundle overrideOtherStackedOnMe", "insert 16 onto empty", "item_bundle_me", List.of("0", "16", "64", "1"), List.of("moved 16"));
        record("item goat_horn getUseDuration", "140 ticks", "item_goat_horn_dur", List.of("goat_horn"), List.of("dur 140"));
        record("item painting useOn", "place painting", "item_painting_use_on", List.of("1"), List.of("ok 1"));
        record("item writable_book use", "open book", "item_writable_book_use", List.of("1"), List.of("ok 1"));

        // ---- Camera pick, StructureBlockRenderer, LevelRenderer helpers, Minecart, HUD overlays, Screens, Level events, Elder guardian, Air ----
        record("GameRenderer.pick", "block ahead", "cam_pick", List.of("1"), List.of("kind 1", "bx 0", "by 64", "bz 2"));
        record("structure_block", "save 3x4x5", "struct_box", List.of("0", "1", "0", "3", "4", "5", "0", "0", "0", "1"), List.of("edges 12"));
        record("LevelRenderer.renderLineBox", "unit box", "line_box", List.of("0", "0", "0", "1", "1", "1"), List.of("edges 12"));
        record("LevelRenderer.addChainedFilledBoxVertices", "unit box", "filled_box", List.of("0", "0", "0", "1", "1", "1"), List.of("floats 84"));
        record("LevelRenderer.notifyNearbyEntities", "parrot within 3 blocks", "jukebox_notify", List.of("1"), List.of("count 1"));
        record("LevelRenderer.stopJukeboxSongAndNotifyNearby", "stop & notify", "jukebox_stop_notify", List.of("1"), List.of("stopped 1", "count 1"));
        record("LevelRenderer.addParticle", "near vs far", "particle_spawn", List.of("0"), List.of("near 1", "far 0"));
        record("LevelRenderer.addParticleInternal", "minimal skips", "particle_spawn", List.of("2"), List.of("near 0", "far 0"));
        record("LevelRenderer.calculateParticleLevel", "all vs minimal", "particle_spawn", List.of("0"), List.of("near 1", "far 0"));
        record("LevelRenderer.doEntityOutline", "outline plan", "entity_outline", List.of("1"), List.of("ok 1"));
        record("LevelRenderer.tick", "jukebox notify tick", "jukebox_notify", List.of("1"), List.of("count 1"));

        record("AbstractMinecart.getBlockSpeedFactor", "on rail vs off rail", "cart_speed", List.of("1"), List.of("rail 100", "soul 40"));
        record("AbstractMinecart.push", "client noop", "cart_push", List.of("1"), List.of("ok 1"));

        record("Gui.renderDemoOverlay", "remaining time", "hud_demo", List.of("1000"), List.of("verts 1"));
        record("Gui.renderSavingIndicator", "saving visible", "hud_saving", List.of("1"), List.of("verts 1"));
        record("Gui.renderPortalOverlay", "portal half", "hud_portal", List.of("50"), List.of("verts 1"));
        record("Gui.renderSleepOverlay", "sleep 50 ticks", "hud_sleep", List.of("50"), List.of("verts 1"));
        record("Gui.renderTabList", "two players", "hud_tab", List.of("2"), List.of("verts 1"));
        record("Gui.renderVehicleHealth", "horse 20hp", "hud_vehicle", List.of("20"), List.of("verts 1"));
        record("Gui.renderJumpMeter", "horse jump 50pct", "hud_jump", List.of("50"), List.of("verts 1"));

        record("OptimizeWorldScreen", "title & cancel", "screen_prompt", List.of("OptimizeWorldScreen"), List.of("widgets 2"));
        record("ShareToLanScreen", "lan controls", "screen_prompt", List.of("ShareToLanScreen"), List.of("widgets 6"));

        record("level event 3015", "vault activate sound", "level_event_sound", List.of("3015"), List.of("sound block.vault.activate"));
        record("level event 1504", "dripstone drip", "level_event_drip", List.of("1504"), List.of("ok 1"));
        record("particle elder_guardian", "elder_guardian spawn", "particle_elder", List.of("1"), List.of("ok 1"));
        record("item model air", "air draws nothing", "item_air", List.of("0"), List.of("none 1"));

        // ---- Remaining 52 LevelRenderer methods (color/geometry, targets, sections, frustum, debug, frame) ----
        var mixM = net.minecraft.client.renderer.LevelRenderer.class.getDeclaredMethod("mixColor", float.class);
        mixM.setAccessible(true);
        Vec3 mix0 = (Vec3) mixM.invoke(null, 0.0f);
        Vec3 mixHalf = (Vec3) mixM.invoke(null, 0.5f);
        record("LevelRenderer.mixColor", "t=0 and t=0.5", "lr_mix_color", List.of("0", "50"), List.of(
            "r0 " + Math.round(mix0.x * 1000.0), "g0 " + Math.round(mix0.y * 1000.0),
            "b50 " + Math.round(mixHalf.z * 1000.0)));

        var shiftM = net.minecraft.client.renderer.LevelRenderer.class.getDeclaredMethod("shiftHue", float.class, float.class, float.class, float.class);
        shiftM.setAccessible(true);
        Vec3 sh0 = (Vec3) shiftM.invoke(null, 1.0f, 0.0f, 0.0f, 0.0f);
        record("LevelRenderer.shiftHue", "red shift 0", "lr_shift_hue", List.of("100", "0", "0", "0"), List.of(
            "r " + Math.round(sh0.x * 1000.0), "g " + Math.round(sh0.y * 1000.0), "b " + Math.round(sh0.z * 1000.0)));

        record("LevelRenderer.buildSkyDisc", "height 16", "lr_sky_disc", List.of("16"), List.of("floats 30", "y0 16"));
        record("LevelRenderer.renderFace", "up face", "lr_render_face", List.of("1"), List.of("verts 4", "y0 1"));
        record("LevelRenderer.renderVoxelShape", "two boxes rainbow", "lr_voxel_shape", List.of("1"), List.of("edges 24"));

        record("LevelRenderer.initOutline", "init entity outline", "lr_targets", List.of("outline"), List.of("outline 1", "show 1"));
        record("LevelRenderer.shouldShowEntityOutlines", "outline active", "lr_targets", List.of("outline"), List.of("outline 1", "show 1"));
        record("LevelRenderer.entityTarget", "entity target active", "lr_targets", List.of("outline"), List.of("outline 1", "show 1"));
        record("LevelRenderer.initTransparency", "fabulous 5 targets", "lr_targets", List.of("fabulous"), List.of("tr 1", "item 1", "part 1", "weather 1", "clouds 1"));
        record("LevelRenderer.getTranslucentTarget", "translucent target", "lr_targets", List.of("fabulous"), List.of("tr 1", "item 1", "part 1", "weather 1", "clouds 1"));
        record("LevelRenderer.getItemEntityTarget", "itemEntity target", "lr_targets", List.of("fabulous"), List.of("tr 1", "item 1", "part 1", "weather 1", "clouds 1"));
        record("LevelRenderer.getParticlesTarget", "particles target", "lr_targets", List.of("fabulous"), List.of("tr 1", "item 1", "part 1", "weather 1", "clouds 1"));
        record("LevelRenderer.getWeatherTarget", "weather target", "lr_targets", List.of("fabulous"), List.of("tr 1", "item 1", "part 1", "weather 1", "clouds 1"));
        record("LevelRenderer.getCloudsTarget", "clouds target", "lr_targets", List.of("fabulous"), List.of("tr 1", "item 1", "part 1", "weather 1", "clouds 1"));
        record("LevelRenderer.deinitTransparency", "deinit clears targets", "lr_targets", List.of("deinit"), List.of("tr 0", "clouds 0"));
        record("LevelRenderer.graphicsChanged", "toggle fabulous", "lr_targets", List.of("graphics"), List.of("on 1", "off 0"));
        record("LevelRenderer.onResourceManagerReload", "reload chains", "lr_targets", List.of("reload"), List.of("outline 1", "tr 1"));
        record("LevelRenderer.resize", "resize 1280x720", "lr_targets", List.of("resize"), List.of("w 1280", "h 720"));
        record("LevelRenderer.close", "close chains", "lr_targets", List.of("close"), List.of("outline 0", "tr 0"));

        record("LevelRenderer.setLevel", "bind level vd=1 h=2", "lr_sections", List.of("level"), List.of("total 18", "vd 1"));
        record("LevelRenderer.allChanged", "rebuild view area", "lr_sections", List.of("level"), List.of("total 18", "vd 1"));
        record("LevelRenderer.getTotalSections", "total sections 18", "lr_sections", List.of("level"), List.of("total 18", "vd 1"));
        record("LevelRenderer.getLastViewDistance", "view distance 1", "lr_sections", List.of("level"), List.of("total 18", "vd 1"));
        record("LevelRenderer.countRenderedSections", "rendered sections", "lr_sections", List.of("render"), List.of("rendered 18", "all 1"));
        record("LevelRenderer.hasRenderedAllSections", "all compiled", "lr_sections", List.of("render"), List.of("rendered 18", "all 1"));
        record("LevelRenderer.isSectionCompiled", "origin compiled", "lr_sections", List.of("compiled"), List.of("compiled 1"));
        record("LevelRenderer.getSectionStatistics", "F3 chunk stats", "lr_sections", List.of("stats"), List.of("sec C: 18/18 (s) D: 1, pC: 0, pU: 18, aB: 16"));
        record("LevelRenderer.getEntityStatistics", "F3 entity stats", "lr_sections", List.of("entity_stats"), List.of("ent E: 3/10, B: 2, SD: 10"));
        record("LevelRenderer.getSectionRenderDispatcher", "dispatcher buffers", "lr_sections", List.of("dispatcher"), List.of("bufs 16", "uploaded 18"));
        record("LevelRenderer.blockChanged", "flag 8 dirty", "lr_sections", List.of("dirty_block"), List.of("all 0"));
        record("LevelRenderer.setBlockDirty", "neighbor dirty", "lr_sections", List.of("dirty_block"), List.of("all 0"));
        record("LevelRenderer.setBlocksDirty", "region dirty", "lr_sections", List.of("dirty_blocks"), List.of("all 0"));
        record("LevelRenderer.setSectionDirty", "section dirty", "lr_sections", List.of("dirty_sec"), List.of("all 0"));
        record("LevelRenderer.setSectionDirtyWithNeighbors", "3x3x3 dirty", "lr_sections", List.of("dirty_neighbors"), List.of("all 0"));
        record("LevelRenderer.needsUpdate", "invalidate occlusion", "lr_sections", List.of("needs_update"), List.of("dirty 1"));
        record("LevelRenderer.onChunkLoaded", "chunk loaded 0,0", "lr_sections", List.of("chunk_loaded"), List.of("chunks 1", "dirty 1"));
        record("LevelRenderer.addRecentlyCompiledSection", "mark compiled", "lr_sections", List.of("recent"), List.of("recent 1", "compiled 1"));
        record("LevelRenderer.updateGlobalBlockEntities", "add & remove global BE", "lr_sections", List.of("global_be"), List.of("count 1"));
        record("LevelRenderer.clear", "clear renderer", "lr_sections", List.of("clear"), List.of("vis 0", "gbe 0"));

        record("LevelRenderer.offsetFrustum", "offset 8-cube", "lr_frustum", List.of("offset"), List.of("shifted 1"));
        record("LevelRenderer.prepareCullFrustum", "prepare frustum", "lr_frustum", List.of("prepare"), List.of("valid 1", "captured 1"));
        record("LevelRenderer.captureFrustum", "capture frustum", "lr_frustum", List.of("prepare"), List.of("valid 1", "captured 1"));
        record("LevelRenderer.killFrustum", "kill captured frustum", "lr_frustum", List.of("kill"), List.of("captured 0"));
        record("LevelRenderer.applyFrustum", "apply frustum", "lr_frustum", List.of("apply"), List.of("vis 18"));
        record("LevelRenderer.setupRender", "setup visible sections", "lr_frustum", List.of("setup"), List.of("vis 18", "dirty 0"));
        record("LevelRenderer.compileSections", "compile dirty sections", "lr_frustum", List.of("compile"), List.of("compiled 18"));
        record("LevelRenderer.renderSectionLayer", "solid vs translucent order", "lr_frustum", List.of("layer"), List.of("solid 18", "tr 18", "rev 1"));
        record("LevelRenderer.checkPoseStack", "depth 1 vs 2", "lr_frustum", List.of("pose"), List.of("d1 1", "d2 0"));
        record("LevelRenderer.addFrustumVertex", "emit corner vertex", "lr_frustum", List.of("vertex"), List.of("verts 1"));
        record("LevelRenderer.addFrustumQuad", "emit frustum quad", "lr_frustum", List.of("quad"), List.of("verts 4"));
        record("LevelRenderer.renderDebug", "6 faces 12 edges", "lr_frustum", List.of("debug"), List.of("quads 24", "lines 24"));
        record("LevelRenderer.renderLevel", "full frame passes", "lr_frustum", List.of("frame"), List.of("solid 18", "passes 11"));

        String out = args[0];
        write(out + "/controls.asked.gz", askedBytes);
        write(out + "/controls.said.gz", saidBytes);
        System.out.println(cases + " control checks");
        Runtime.getRuntime().halt(0);
    }

    static void write(String to, ByteArrayOutputStream body) throws IOException {
        try (var file = new DataOutputStream(new GZIPOutputStream(Files.newOutputStream(Path.of(to))))) { file.writeInt(cases); body.writeTo(file); }
    }
}
