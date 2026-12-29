import java.io.*;
import java.lang.reflect.*;
import java.nio.file.*;
import java.util.*;
import java.util.zip.GZIPOutputStream;
import java.util.zip.ZipFile;
import net.minecraft.client.Options;
import net.minecraft.client.model.geom.ModelLayers;
import net.minecraft.client.model.geom.ModelPart;
import net.minecraft.client.renderer.FogRenderer;
import net.minecraft.client.renderer.LightTexture;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.core.registries.Registries;
import net.minecraft.network.ProtocolInfo;
import net.minecraft.network.protocol.PacketFlow;
import net.minecraft.resources.RegistryDataLoader;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.state.BlockBehaviour;

/**
 * Everything the 1.21.1 client does, one line each: `kind TAB thing TAB the vanilla code or data that decides it TAB proof`.
 * Proof is a pattern over the names of the scorer's checks that ask vanilla about this thing; empty when nothing asks yet.
 * Read from the jar's own registries, classes and files: nothing is on the list, or off it, by hand.
 */
public class AskList {
    static final TreeMap<String, String> lines = new TreeMap<>();
    static void add(String kind, String thing, String where, String proof) {
        if (kind.equals("movement rule")) proof = "^(movement|riding|controls)\\." + quote(thing) + "(/|,)"; // vanilla's own player, on foot and riding, says which of them it came by; the others stay unasked
        lines.merge(kind + "\t" + thing + "\t" + where, proof, (a, b) -> a.isEmpty() ? b : b.isEmpty() || a.equals(b) ? a : a + "|" + b);
    }
    static void add(String kind, String thing, String where) { add(kind, thing, where, ""); }
    static String path(Class<?> c) { return c.getName().replace('.', '/'); }
    static String simple(Class<?> c) { return c.getName().replaceAll(".*\\.", ""); }
    static String id(net.minecraft.resources.ResourceLocation r) { return r.getNamespace().equals("minecraft") ? r.getPath() : r.toString(); }
    static String quote(String s) { return s.replaceAll("([.\\\\+*?\\[^\\]$(){}=!<>|:-])", "\\\\$1"); }

    /** The nearest class from `of` up to (not including) `base` that declares a method of this name. */
    static Class<?> owner(Class<?> of, Class<?> base, String name) {
        for (Class<?> c = of; c != null && c != base; c = c.getSuperclass())
            for (Method m : c.getDeclaredMethods()) if (m.getName().equals(name) && !m.isSynthetic()) return c;
        return null;
    }
    static void methods(String kind, Class<?> c, String proof) {
        for (Method m : c.getDeclaredMethods()) if (!m.isSynthetic() && !m.getName().startsWith("lambda$")) add(kind, simple(c) + "." + m.getName(), path(c) + "." + m.getName(), proof);
    }

    /** The game mode's own methods: what each sends or predicts, as the families that run it find. */
    static final Map<String, String> GAME_MODE = Map.ofEntries(
        Map.entry("handleInventoryButtonClick", "^sends\\.sends mode/handleInventoryButtonClick, "),
        Map.entry("handlePickItem", "^sends\\.sends mode/handlePickItem, "),
        Map.entry("handlePlaceRecipe", "^sends\\.sends mode/handlePlaceRecipe, "),
        Map.entry("releaseUsingItem", "^sends\\.sends mode/releaseUsingItem, "),
        Map.entry("ensureHasSentCarriedItem", "^sends\\.sends mode/ensureHasSentCarriedItem, "),
        Map.entry("handleSlotStateChanged", "^sends\\.sends mode/handleSlotStateChanged, "),
        Map.entry("adjustPlayer", "^handles\\.handles play/game_event, "),
        Map.entry("canHurtPlayer", "^handles\\.handles play/game_event, "),
        Map.entry("hasExperience", "^handles\\.handles play/game_event, "),
        Map.entry("hasInfiniteItems", "^handles\\.handles play/game_event, "),
        Map.entry("hasMissTime", "^handles\\.handles play/game_event, "),
        Map.entry("isAlwaysFlying", "^handles\\.handles play/game_event, "),
        Map.entry("getPreviousPlayerMode", "^handles\\.handles play/game_event, "),
        Map.entry("isServerControlledInventory", "^handles\\.handles play/set_passengers, "),
        Map.entry("stopDestroyBlock", "^sends\\.sends mode/stopDestroyBlock, "),
        Map.entry("startDestroyBlock", "^sends\\.sends mode/startDestroyBlock, "),
        Map.entry("continueDestroyBlock", "^sends\\.sends mode/continueDestroyBlock, "),
        Map.entry("sameDestroyTarget", "^sends\\.sends mode/continueDestroyBlock, "),
        Map.entry("startPrediction", "^sends\\.sends mode/continueDestroyBlock, "),
        Map.entry("attack", "^sends\\.sends mode/attack, "),
        Map.entry("interact", "^sends\\.sends mode/interact, "),
        Map.entry("interactAt", "^sends\\.sends mode/interactAt, "),
        Map.entry("handleCreativeModeItemAdd", "^sends\\.sends mode/handleCreativeModeItemAdd, "),
        Map.entry("handleCreativeModeItemDrop", "^sends\\.sends mode/handleCreativeModeItemDrop, "),
        Map.entry("useItemOn", "^uses\\.block "),
        Map.entry("performUseItemOn", "^uses\\.block "),
        Map.entry("useItem", "^uses\\.item .* use, "),
        Map.entry("destroyBlock", "^uses\\.block .* playerWillDestroy,"),
        Map.entry("createPlayer", "^controls\\.MultiPlayerGameMode\\.createPlayer,"),
        Map.entry("getDestroyStage", "^controls\\.MultiPlayerGameMode\\.getDestroyStage,"),
        Map.entry("isDestroying", "^controls\\.MultiPlayerGameMode\\.isDestroying,"),
        Map.entry("tick", "^controls\\.MultiPlayerGameMode\\.tick,"),
        Map.entry("handleInventoryMouseClick", "^controls\\.MultiPlayerGameMode\\.handleInventoryMouseClick,"),
        Map.entry("getPlayerMode", "^handles\\.handles play/game_event, "),
        Map.entry("setLocalMode", "^handles\\.handles play/game_event, "));

    // ---- packets ----
    /** What the sign_in family asks vanilla's login and cookie handlers. */
    static final Set<String> SIGNING_IN = Set.of("handles login/hello",
        "handles login/custom_query",
        "handles login/cookie_request",
        "handles login/login_compression",
        "handles login/game_profile",
        "handles login/login_disconnect",
        "handles configuration/cookie_request",
        "handles configuration/store_cookie",
        "handles play/cookie_request",
        "handles play/store_cookie",
        "sends login/hello",
        "sends login/key",
        "sends login/cookie_response",
        "sends login/custom_query_answer",
        "sends login/login_acknowledged",
        "sends configuration/client_information",
        "sends configuration/custom_payload",
        "sends configuration/cookie_response",
        "sends play/cookie_response",
        "sends handshake/intention");
    /** What the sends family has the client's own senders say, to compare with vanilla's bytes. */
    static final Set<String> SAID = Set.of("sends status/status_request", "sends status/ping_request",
        "sends play/set_command_block", "sends play/set_command_minecart", "sends play/set_structure_block",
        "sends play/set_jigsaw_block", "sends play/jigsaw_generate",
        "sends play/container_slot_state_changed",
        "sends play/configuration_acknowledged",
        "sends play/client_information",
        "sends play/move_player_pos",
        "sends play/move_player_rot",
        "sends play/move_player_status_only",
        "sends play/move_vehicle",
        "sends play/player_abilities",
        "sends play/player_input",
        "sends play/chat_command",
        "sends play/client_command",
        "sends play/command_suggestion",
        "sends play/container_button_click",
        "sends play/container_close",
        "sends play/edit_book",
        "sends play/interact",
        "sends play/paddle_boat",
        "sends play/pick_item",
        "sends play/place_recipe",
        "sends play/player_action",
        "sends play/player_command",
        "sends play/recipe_book_change_settings",
        "sends play/rename_item",
        "sends play/select_trade",
        "sends play/set_beacon",
        "sends play/set_carried_item",
        "sends play/set_creative_mode_slot",
        "sends play/sign_update",
        "sends play/swing",
        "sends play/use_item",
        "sends play/use_item_on",
        "sends configuration/finish_configuration",
        "sends configuration/resource_pack",
        "sends play/change_difficulty",
        "sends play/chat_ack",
        "sends play/chat_command_signed",
        "sends play/chat_session_update",
        "sends play/custom_payload",
        "sends play/debug_sample_subscription",
        "sends play/block_entity_tag_query",
        "sends play/entity_tag_query",
        "sends play/lock_difficulty",
        "sends play/ping_request",
        "sends play/recipe_book_seen_recipe",
        "sends play/resource_pack",
        "sends play/seen_advancements",
        "sends play/teleport_to_entity");
    /** What the handles family has the client's own handler take in, to compare with what vanilla's listener leaves. */
    static final Set<String> HANDLED = Set.of("handles status/status_response", "handles status/pong_response",
        "handles play/sound",
        "handles play/sound_entity",
        "handles play/stop_sound",
        "handles play/player_look_at",
        "handles play/set_border_lerp_size",
        "handles configuration/keep_alive",
        "handles configuration/ping",
        "handles configuration/select_known_packs",
        "handles play/set_entity_motion",
        "handles play/explode",
        "handles play/add_experience_orb",
        "handles play/take_item_entity",
        "handles play/player_info_update",
        "handles play/player_info_remove",
        "handles play/award_stats",
        "handles play/hurt_animation",
        "handles play/damage_event",
        "handles play/keep_alive",
        "handles play/ping",
        "handles play/set_passengers",
        "handles play/set_camera",
        "handles play/disconnect",
        "handles configuration/disconnect",
        "handles play/level_chunk_with_light",
        "handles play/command_suggestions",
        "handles play/block_entity_data",
        "handles play/set_player_team",
        "handles play/chunk_batch_start",
        "handles play/chunk_batch_finished",
        "handles play/player_combat_enter",
        "handles play/player_combat_end",
        "handles play/block_destruction",
        "handles play/move_entity_pos",
        "handles play/move_entity_pos_rot",
        "handles play/move_entity_rot",
        "handles play/rotate_head",
        "handles play/teleport_entity",
        "handles play/block_update",
        "handles play/section_blocks_update",
        "handles play/add_entity",
        "handles play/remove_entities",
        "handles play/cooldown",
        "handles play/clear_titles",
        "handles play/set_chunk_cache_radius",
        "handles play/set_objective",
        "handles play/set_score",
        "handles play/reset_score",
        "handles play/forget_level_chunk",
        "handles play/update_mob_effect",
        "handles play/remove_mob_effect",
        "handles play/player_position",
        "handles play/change_difficulty",
        "handles play/container_set_content",
        "handles play/container_set_slot",
        "handles play/game_event",
        "handles play/initialize_border",
        "handles play/player_abilities",
        "handles play/set_action_bar_text",
        "handles play/set_border_center",
        "handles play/set_border_size",
        "handles play/set_carried_item",
        "handles play/set_chunk_cache_center",
        "handles play/set_default_spawn_position",
        "handles play/set_experience",
        "handles play/set_health",
        "handles play/set_simulation_distance",
        "handles play/set_subtitle_text",
        "handles play/set_time",
        "handles play/set_title_text",
        "handles play/set_titles_animation",
        "handles play/tab_list",
        "handles configuration/custom_payload",
        "handles configuration/custom_report_details",
        "handles configuration/reset_chat",
        "handles configuration/resource_pack_pop",
        "handles configuration/resource_pack_push",
        "handles configuration/server_links",
        "handles configuration/update_enabled_features",
        "handles configuration/update_tags",
        "handles play/bundle_delimiter",
        "handles play/commands",
        "handles play/container_close",
        "handles play/custom_chat_completions",
        "handles play/custom_payload",
        "handles play/custom_report_details",
        "handles play/debug_sample",
        "handles play/delete_chat",
        "handles play/open_book",
        "handles play/pong_response",
        "handles play/projectile_power",
        "handles play/resource_pack_pop",
        "handles play/resource_pack_push",
        "handles play/select_advancements_tab",
        "handles play/server_data",
        "handles play/server_links",
        "handles play/set_border_warning_delay",
        "handles play/set_border_warning_distance",
        "handles play/tag_query",
        "handles play/ticking_state",
        "handles play/ticking_step",
        "handles play/update_tags",
        "handles configuration/transfer",
        "handles play/block_changed_ack",
        "handles play/chunks_biomes",
        "handles play/disguised_chat",
        "handles play/light_update",
        "handles play/move_vehicle",
        "handles play/place_ghost_recipe",
        "handles play/player_chat",
        "handles play/recipe",
        "handles play/respawn",
        "handles play/set_entity_link",
        "handles play/transfer",
        "handles play/update_advancements",
        "handles play/update_recipes");
    /** What the client sends back on its own, seen on what the handles family had it take in. */
    static final Map<String, String> REPLIED = Map.of("sends configuration/keep_alive", "configuration/keep_alive", "sends configuration/pong", "configuration/ping",
        "sends configuration/select_known_packs", "configuration/select_known_packs", "sends play/keep_alive", "play/keep_alive", "sends play/pong", "play/ping",
        "sends play/accept_teleportation", "play/player_position", "sends play/move_player_pos_rot", "play/player_position",
        "sends play/chunk_batch_received", "play/chunk_batch_finished");
    /** Messages another family hands the client as the server sends them, and compares what comes of it. */
    static final Map<String, String> SEEN = Map.ofEntries(Map.entry("handles play/start_configuration", "^sends\\.sends play/configuration_acknowledged, "),
        Map.entry("handles configuration/finish_configuration", "^sends\\.sends configuration/finish_configuration, "),
        Map.entry("handles play/open_screen", "^ui\\.ContainerScreen: generic_9x3/"),
        Map.entry("handles play/merchant_offers", "^ui\\.MerchantScreen: merchant at"),
        Map.entry("handles play/horse_screen_open", "^ui\\.HorseInventoryScreen: horse/"),
        Map.entry("handles play/open_sign_editor", "^ui\\.SignEditScreen: \\w+ to write on/"),
        Map.entry("handles play/player_combat_kill", "^ui\\.DeathScreen: dead/"),
        Map.entry("handles play/login", "^ui\\.DeathScreen: dead for good/"),
        Map.entry("handles play/container_set_data", "^ui\\.\\w*Furnace\\w*: \\w+ with \\["),
        Map.entry("handles play/system_chat", "^ui\\.HUD: \\d+ lines of chat/"),
        Map.entry("handles play/set_display_objective", "^ui\\.HUD: \\d+ scores/"),
        Map.entry("handles play/boss_event", "^ui\\.HUD: \\d+ boss bars/"),
        Map.entry("handles play/update_attributes", "^ui\\.HUD: armour at \\d+/"),
        Map.entry("handles play/animate", "^entities\\.\\w+ swinging its arm/"),
        Map.entry("handles play/entity_event", "^entities\\.\\w+ event \\d+/"),
        Map.entry("handles play/set_entity_data", "^entities\\.\\w+ Entity\\.DATA_"),
        Map.entry("handles play/set_equipment", "^entities\\.\\w+ holding "),
        Map.entry("handles play/block_event", "^block-entities\\..* block event "),
        Map.entry("handles play/level_particles", "^particles\\.sent "),
        Map.entry("handles play/map_item_data", "^maps\\."),
        Map.entry("handles configuration/registry_data", "^registries\\."),
        Map.entry("handles play/level_event", "^level-events\\."));
    static void packets(String phase, ProtocolInfo.Unbound<?, ?> p) {
        p.listPackets((type, n) -> {
            boolean in = type.flow() == PacketFlow.CLIENTBOUND;
            String proof = !in && phase.equals("play") ? "^multiplayer_wire_actions\\..*_" + Integer.toHexString(n) + "$" : "";
            String told = (in ? "handles " : "sends ") + phase + "/" + type.id().getPath();
            if (SAID.contains(told)) proof = "^sends\\." + told + ", ";
            if (HANDLED.contains(told)) proof = "^handles\\." + told + ", ";
            if (SIGNING_IN.contains(told)) proof = "^sign_in\\." + told + ", ";
            if (REPLIED.containsKey(told)) proof = "^handles\\.handles " + REPLIED.get(told) + ", reply$";
            if (SEEN.containsKey(told)) proof = SEEN.get(told);
            add(in ? "packet handled" : "packet sent", phase + "/" + type.id().getPath() + " " + n, "net/minecraft/network/protocol/" + phase, proof);
        });
    }

    // ---- renderers and the models they are built from ----
    /** The model layers a renderer holds: every ModelPart reachable from it names the layer it was baked from. */
    static void layersOf(Object o, int depth, Set<Object> seen, Set<String> layers) {
        if (o == null || depth > 6 || !seen.add(o)) return;
        if (o instanceof ModelPart p) {
            String at = Steps.PARTS.get(p);
            if (at != null) layers.add(at.substring(at.indexOf(" of ") + 4));
            return;
        }
        if (o instanceof Map<?, ?> m) { for (Object v : m.values()) layersOf(v, depth + 1, seen, layers); return; }
        if (o instanceof Iterable<?> i) { for (Object v : i) layersOf(v, depth + 1, seen, layers); return; }
        if (o instanceof Object[] a) { for (Object v : a) layersOf(v, depth + 1, seen, layers); return; }
        if (!o.getClass().getName().startsWith("net.minecraft.client.model") && !o.getClass().getName().startsWith("net.minecraft.client.renderer.entity") && !o.getClass().getName().startsWith("net.minecraft.client.renderer.blockentity") && !o.getClass().getName().startsWith("net.minecraft.client.renderer.BlockEntityWithoutLevel")) return;
        if (o.getClass().getName().endsWith("Dispatcher") || o.getClass().getSimpleName().equals("ItemRenderer")) return;
        for (Class<?> c = o.getClass(); c != null && c != Object.class; c = c.getSuperclass())
            for (Field f : c.getDeclaredFields()) {
                if (Modifier.isStatic(f.getModifiers()) || f.getType().isPrimitive()) continue;
                try { layersOf(Vanilla.get(o, c, f.getName()), depth + 1, seen, layers); } catch (Throwable ignored) { /* not an object field */ }
            }
    }

    static final Map<String, String> layerProof = new TreeMap<>();
    static void rendered(String thing, String kind, Object renderer, String proof) {
        if (renderer instanceof net.minecraft.client.renderer.entity.NoopRenderer) return; // vanilla draws nothing
        add(kind, thing, path(renderer.getClass()), proof);
        Set<String> layers = new TreeSet<>();
        layersOf(renderer, 0, Collections.newSetFromMap(new IdentityHashMap<>()), layers);
        for (String l : layers) layerProof.merge(l, proof, (a, b) -> a + "|" + b);
    }

    static void renderers() {
        var entities = (Map<?, ?>) Vanilla.get(Drawing.entities, net.minecraft.client.renderer.entity.EntityRenderDispatcher.class, "renderers");
        for (var e : entities.entrySet()) {
            var type = (net.minecraft.world.entity.EntityType<?>) e.getKey();
            String name = id(BuiltInRegistries.ENTITY_TYPE.getKey(type)), proof = (Set.of("fishing_bobber", "lightning_bolt", "text_display").contains(name) ? "^figures\\." : "^entities\\.") + quote(name) + " ";
            rendered(name, "entity renderer", e.getValue(), proof);
            if (e.getValue() instanceof net.minecraft.client.renderer.entity.LivingEntityRenderer<?, ?> living)
                for (Object layer : (List<?>) Vanilla.get(living, net.minecraft.client.renderer.entity.LivingEntityRenderer.class, "layers")) add("render layer", name + " " + simple(layer.getClass()), path(layer.getClass()), proof);
        }
        var players = (Map<?, ?>) Vanilla.get(Drawing.entities, net.minecraft.client.renderer.entity.EntityRenderDispatcher.class, "playerRenderers");
        for (var e : players.entrySet()) {
            String name = "player " + e.getKey().toString().toLowerCase(Locale.ROOT), proof = "^entities\\.player ";
            rendered(name, "entity renderer", e.getValue(), proof);
            for (Object layer : (List<?>) Vanilla.get(e.getValue(), net.minecraft.client.renderer.entity.LivingEntityRenderer.class, "layers")) add("render layer", name + " " + simple(layer.getClass()), path(layer.getClass()), proof);
        }
        var blocks = (Map<?, ?>) Vanilla.get(Drawing.blockEntities, net.minecraft.client.renderer.blockentity.BlockEntityRenderDispatcher.class, "renderers");
        for (var e : blocks.entrySet()) {
            var type = (net.minecraft.world.level.block.entity.BlockEntityType<?>) e.getKey();
            var names = new TreeSet<String>();
            for (Object b : (Set<?>) Vanilla.get(type, net.minecraft.world.level.block.entity.BlockEntityType.class, "validBlocks")) names.add(quote(id(BuiltInRegistries.BLOCK.getKey((Block) b))));
            rendered(id(BuiltInRegistries.BLOCK_ENTITY_TYPE.getKey(type)), "block entity renderer", e.getValue(), (e.getKey() == net.minecraft.world.level.block.entity.BlockEntityType.END_PORTAL || e.getKey() == net.minecraft.world.level.block.entity.BlockEntityType.END_GATEWAY ? "^(block-entities|portals)" : "^block-entities") + "\\.(" + String.join("|", names) + ") ");
        }
        layerProof.putIfAbsent("shield", "^hands\\.shield[ /]|^slots\\.shield[ /]");
        ModelLayers.getKnownLocations().forEach(l -> {
            String name = l.getModel().getPath() + (l.getLayer().equals("main") ? "" : "#" + l.getLayer());
            add("model layer", name, "net/minecraft/client/model/geom/ModelLayers", String.join("|", new TreeSet<>(List.of(layerProof.getOrDefault(name, "").split("\\|(?=\\^)")))));
        });
    }

    // ---- what blocks and items are drawn from ----
    static void blocksAndItems() {
        for (Block b : BuiltInRegistries.BLOCK) {
            String name = id(BuiltInRegistries.BLOCK.getKey(b));
            if (b.defaultBlockState().getRenderShape() == net.minecraft.world.level.block.RenderShape.MODEL) add("block model", name, "assets/minecraft/blockstates/" + name + ".json", "^blocks\\." + quote(name) + "/");
        }
        for (var item : BuiltInRegistries.ITEM) {
            String name = id(BuiltInRegistries.ITEM.getKey(item));
            add("item model", name, "assets/minecraft/models/item/" + name + ".json", "^(slots|hands)\\." + quote(name) + "[ /]");
        }
        // What a filled map shows, whoever holds it: every colour it may be told, and every mark.
        for (int n = 0; n < 256; n += 4) {
            var colour = net.minecraft.world.level.material.MapColor.byId(n >> 2);
            add("map colour", (n >> 2) + (colour == net.minecraft.world.level.material.MapColor.NONE ? " nothing" : ""), "net/minecraft/world/level/material/MapColor.getColorFromPackedId", "^maps\\.a map of every colour ");
        }
        for (var mark : BuiltInRegistries.MAP_DECORATION_TYPE) add("map mark", id(BuiltInRegistries.MAP_DECORATION_TYPE.getKey(mark)), "net/minecraft/client/gui/MapRenderer.draw", "^maps\\.a map with every mark ");
    }

    // ---- what each block does besides being drawn ----
    static void blocksAtWork() throws Exception {
        for (Block b : BuiltInRegistries.BLOCK) {
            if (b.defaultBlockState().isAir()) continue;
            String name = id(BuiltInRegistries.BLOCK.getKey(b));
            add("block light", name, "net/minecraft/world/level/lighting/LightEngine.runLightUpdates", "^light\\." + quote(name) + "/");
            add("block sound", name, "net/minecraft/world/level/block/SoundType", "^block-sounds\\." + quote(name) + "/");
            add("block pushed", name, "net/minecraft/world/level/block/piston/PistonBaseBlock.moveBlocks", "^pistons\\." + quote(name) + ": ");
        }
        var used = Moving.used();
        for (var s : Vanilla.atlases.get(net.minecraft.client.renderer.texture.TextureAtlas.LOCATION_BLOCKS).values()) {
            String name = s.contents().name().getPath();
            if (used.containsKey(s) || s.contents().createTicker() != null) add("block picture", name, "assets/minecraft/textures/" + name + ".png", "^textures\\." + quote(name) + ", ");
        }
        for (Field f : net.minecraft.world.level.block.LevelEvent.class.getDeclaredFields()) {
            if (f.getType() != int.class) continue;
            int n = f.getInt(null);
            String at = "net/minecraft/client/renderer/LevelRenderer.levelEvent", name = f.getName().toLowerCase(Locale.ROOT) + " " + n;
            add("level event", name + ", heard", at, n == 2001 ? "^block-sounds\\..*/broken, " : n == 3008 ? "^block-sounds\\..*/brushed away, " : "^block-sounds\\.level event " + n + "/");
            add("level event", name + ", seen", at, "^level-events\\.level event " + n + " ");
        }
    }

    // ---- what is heard ----
    /** The scorer's check of a day spent in one biome. */
    static String day(String biome, String what) { return "^sounds\\.a day in " + quote(biome) + "/" + what + "$"; }
    static void sounds() {
        for (var s : BuiltInRegistries.SOUND_EVENT) add("sound event", id(s.getLocation()), "net/minecraft/sounds/SoundEvents", "^soundevents\\." + quote(id(s.getLocation())) + "/");
        var biomes = Stage.access.registryOrThrow(Registries.BIOME);
        biomes.holders().forEach(h -> {
            String name = h.key().location().getPath();
            var b = h.value();
            b.getAmbientLoop().ifPresent(s -> add("ambience", name + " loop " + id(s.value().getLocation()), "net/minecraft/client/resources/sounds/BiomeAmbientSoundsHandler", day(name, "loops")));
            b.getAmbientMood().ifPresent(s -> add("ambience", name + " mood " + id(s.getSoundEvent().value().getLocation()), "net/minecraft/client/resources/sounds/BiomeAmbientSoundsHandler", day(name, "mood")));
            b.getAmbientAdditions().ifPresent(s -> add("ambience", name + " additions " + id(s.getSoundEvent().value().getLocation()), "net/minecraft/client/resources/sounds/BiomeAmbientSoundsHandler", day(name, "additions")));
            b.getAmbientParticle().ifPresent(s -> add("ambience", name + " particle", "net/minecraft/world/level/biome/AmbientParticleSettings", "^particles\\.the air of " + quote(name) + "/"));
            b.getBackgroundMusic().ifPresent(m -> add("music rule", "in " + name + " " + id(m.getEvent().value().getLocation()), "net/minecraft/client/Minecraft.getSituationalMusic", day(name, "music")));
        });
        for (Field f : net.minecraft.sounds.Musics.class.getDeclaredFields())
            if (Modifier.isStatic(f.getModifiers()) && f.getType() == net.minecraft.sounds.Music.class)
                add("music rule", "situation " + f.getName().toLowerCase(Locale.ROOT), "net/minecraft/sounds/Musics." + f.getName(), switch (f.getName()) {
                    case "MENU" -> "^sounds\\.on the title screen/music$";
                    case "CREDITS" -> "^sounds\\.on the credits screen/music$";
                    case "CREATIVE" -> "^sounds\\.building in peace[^/]*/music$";
                    case "END", "END_BOSS" -> "^sounds\\.to the End and back[^/]*/music$";
                    case "UNDER_WATER" -> "^sounds\\.(a dive|music that goes on under water)[^/]*/music$";
                    case "GAME" -> day("plains", "music");
                    default -> ""; // the credits are not asked
                });
        methods("music rule", net.minecraft.client.sounds.MusicManager.class, "^sounds\\..*/music$");
        for (String c : new String[] { "BiomeAmbientSoundsHandler", "UnderwaterAmbientSoundHandler", "UnderwaterAmbientSoundInstances", "BubbleColumnAmbientSoundHandler", "ElytraOnPlayerSoundInstance", "MinecartSoundInstance", "RidingMinecartSoundInstance", "BeeSoundInstance", "GuardianAttackSoundInstance", "SnifferSoundInstance" }) {
            String asked = switch (c) {
                case "BiomeAmbientSoundsHandler" -> "^sounds\\..*/(loops|mood|additions)$";
                case "UnderwaterAmbientSoundHandler", "UnderwaterAmbientSoundInstances" -> "^sounds\\..*/water$";
                case "BubbleColumnAmbientSoundHandler" -> "^sounds\\..*/bubbles$";
                case "ElytraOnPlayerSoundInstance" -> "^moving-sounds\\.gliding";
                case "MinecartSoundInstance" -> "^moving-sounds\\.[a-z_]*minecart ";
                case "RidingMinecartSoundInstance" -> "^moving-sounds\\.(riding a|getting out of a) minecart";
                case "BeeSoundInstance" -> "^moving-sounds\\.a bee ";
                case "GuardianAttackSoundInstance" -> "^moving-sounds\\.(elder_)?guardian ";
                case "SnifferSoundInstance" -> "^moving-sounds\\.a sniffer ";
                default -> throw new IllegalStateException(c + " is asked nowhere");
            };
            try { methods("ambience", Class.forName("net.minecraft.client.resources.sounds." + c), asked); } catch (ClassNotFoundException e) { throw new IllegalStateException(e); }
        }
    }

    // ---- what is in the air, the sky, the fog and the light ----
    static void air() {
        for (var p : BuiltInRegistries.PARTICLE_TYPE) {
            String name = id(BuiltInRegistries.PARTICLE_TYPE.getKey(p));
            add("particle", name, "net/minecraft/client/particle/ParticleEngine.register", "^particles\\.sent " + quote(name) + "/");
        }
        var effects = (Map<?, ?>) Vanilla.get(null, net.minecraft.client.renderer.DimensionSpecialEffects.class, "EFFECTS");
        for (var e : effects.entrySet()) {
            String dimension = id((net.minecraft.resources.ResourceLocation) e.getKey());
            for (Method m : e.getValue().getClass().getDeclaredMethods())
                if (!m.isSynthetic()) add("dimension effect", dimension + " " + m.getName(), path(e.getValue().getClass()) + "." + m.getName(), "^sky\\..*, " + dimension + "(, [0-9]+)?/");
            add("dimension effect", dimension + " sky, clouds, ground and light flags", path(e.getValue().getClass()) + ".<init>", "^sky\\..*, " + dimension + "(, [0-9]+)?/");
        }
        methods("fog rule", FogRenderer.class, "^sky\\..*/fog");
        for (Class<?> c : FogRenderer.class.getDeclaredClasses()) methods("fog rule", c, "^sky\\..*(blindness|darkness).*/fog");
        methods("light rule", LightTexture.class, "^sky\\..*/light$");
        Stage.access.registryOrThrow(Registries.BIOME).holders().forEach(h -> {
            String name = h.key().location().getPath();
            var at = "data/minecraft/worldgen/biome/" + name + ".json";
            add("fog rule", "biome " + name + " fog colour", at, "^sky\\." + quote(name) + "/fog");
            add("fog rule", "biome " + name + " water fog colour", at, "^sky\\." + quote(name) + " under water/fog");
            add("light rule", "biome " + name + " sky colour", at, "^sky\\." + quote(name) + "/sky$");
        });
        methods("sky renderer", net.minecraft.client.renderer.LevelRenderer.class, "");
        lines.keySet().removeIf(k -> k.startsWith("sky renderer\t") && !k.matches("(?i).*(sky|star|cloud|rain|snow|weather|border|outline|breaking|global|levelevent).*"));
        String[][] sky = { { "renderSnowAndRain", "^weather\\." }, { "tickRain", "^rainfall\\." }, { "renderClouds", "^clouds\\." }, { "buildClouds", "^clouds\\." }, { "playJukeboxSong", "^block-sounds\\.level event 1010/" },
            { "stopJukeboxSong", "^block-sounds\\.level event 1011/" }, { "destroyBlockProgress", "^handles\\.handles play/block_destruction, " }, { "removeProgress", "^handles\\.handles play/block_destruction, " },
            { "doesMobEffectBlockSky", "^sky\\..*(blindness|darkness)" }, { "getLightColor", "^light\\." }, { "renderEntity", "^entities\\." },
            { "renderLineBox", "^controls\\.LevelRenderer\\.renderLineBox," }, { "addChainedFilledBoxVertices", "^controls\\.LevelRenderer\\.addChainedFilledBoxVertices," },
            { "notifyNearbyEntities", "^controls\\.LevelRenderer\\.notifyNearbyEntities," }, { "stopJukeboxSongAndNotifyNearby", "^controls\\.LevelRenderer\\.stopJukeboxSongAndNotifyNearby," },
            { "addParticle", "^controls\\.LevelRenderer\\.addParticle," }, { "addParticleInternal", "^controls\\.LevelRenderer\\.addParticleInternal," },
            { "calculateParticleLevel", "^controls\\.LevelRenderer\\.calculateParticleLevel," }, { "doEntityOutline", "^controls\\.LevelRenderer\\.doEntityOutline," },
            { "tick", "^controls\\.LevelRenderer\\.tick," },
            { "addFrustumQuad", "^controls\\.LevelRenderer\\.addFrustumQuad," }, { "addFrustumVertex", "^controls\\.LevelRenderer\\.addFrustumVertex," },
            { "addRecentlyCompiledSection", "^controls\\.LevelRenderer\\.addRecentlyCompiledSection," }, { "allChanged", "^controls\\.LevelRenderer\\.allChanged," },
            { "applyFrustum", "^controls\\.LevelRenderer\\.applyFrustum," }, { "blockChanged", "^controls\\.LevelRenderer\\.blockChanged," },
            { "buildSkyDisc", "^controls\\.LevelRenderer\\.buildSkyDisc," }, { "captureFrustum", "^controls\\.LevelRenderer\\.captureFrustum," },
            { "checkPoseStack", "^controls\\.LevelRenderer\\.checkPoseStack," }, { "clear", "^controls\\.LevelRenderer\\.clear," },
            { "close", "^controls\\.LevelRenderer\\.close," }, { "compileSections", "^controls\\.LevelRenderer\\.compileSections," },
            { "countRenderedSections", "^controls\\.LevelRenderer\\.countRenderedSections," }, { "deinitTransparency", "^controls\\.LevelRenderer\\.deinitTransparency," },
            { "entityTarget", "^controls\\.LevelRenderer\\.entityTarget," }, { "getCloudsTarget", "^controls\\.LevelRenderer\\.getCloudsTarget," },
            { "getEntityStatistics", "^controls\\.LevelRenderer\\.getEntityStatistics," }, { "getItemEntityTarget", "^controls\\.LevelRenderer\\.getItemEntityTarget," },
            { "getLastViewDistance", "^controls\\.LevelRenderer\\.getLastViewDistance," }, { "getParticlesTarget", "^controls\\.LevelRenderer\\.getParticlesTarget," },
            { "getSectionRenderDispatcher", "^controls\\.LevelRenderer\\.getSectionRenderDispatcher," }, { "getSectionStatistics", "^controls\\.LevelRenderer\\.getSectionStatistics," },
            { "getTotalSections", "^controls\\.LevelRenderer\\.getTotalSections," }, { "getTranslucentTarget", "^controls\\.LevelRenderer\\.getTranslucentTarget," },
            { "getWeatherTarget", "^controls\\.LevelRenderer\\.getWeatherTarget," }, { "graphicsChanged", "^controls\\.LevelRenderer\\.graphicsChanged," },
            { "hasRenderedAllSections", "^controls\\.LevelRenderer\\.hasRenderedAllSections," }, { "initOutline", "^controls\\.LevelRenderer\\.initOutline," },
            { "initTransparency", "^controls\\.LevelRenderer\\.initTransparency," }, { "isSectionCompiled", "^controls\\.LevelRenderer\\.isSectionCompiled," },
            { "killFrustum", "^controls\\.LevelRenderer\\.killFrustum," }, { "mixColor", "^controls\\.LevelRenderer\\.mixColor," },
            { "needsUpdate", "^controls\\.LevelRenderer\\.needsUpdate," }, { "offsetFrustum", "^controls\\.LevelRenderer\\.offsetFrustum," },
            { "onChunkLoaded", "^controls\\.LevelRenderer\\.onChunkLoaded," }, { "onResourceManagerReload", "^controls\\.LevelRenderer\\.onResourceManagerReload," },
            { "prepareCullFrustum", "^controls\\.LevelRenderer\\.prepareCullFrustum," }, { "renderDebug", "^controls\\.LevelRenderer\\.renderDebug," },
            { "renderFace", "^controls\\.LevelRenderer\\.renderFace," }, { "renderLevel", "^controls\\.LevelRenderer\\.renderLevel," },
            { "renderSectionLayer", "^controls\\.LevelRenderer\\.renderSectionLayer," }, { "renderVoxelShape", "^controls\\.LevelRenderer\\.renderVoxelShape," },
            { "resize", "^controls\\.LevelRenderer\\.resize," }, { "setBlockDirty", "^controls\\.LevelRenderer\\.setBlockDirty," },
            { "setBlocksDirty", "^controls\\.LevelRenderer\\.setBlocksDirty," }, { "setLevel", "^controls\\.LevelRenderer\\.setLevel," },
            { "setSectionDirty", "^controls\\.LevelRenderer\\.setSectionDirty," }, { "setSectionDirtyWithNeighbors", "^controls\\.LevelRenderer\\.setSectionDirtyWithNeighbors," },
            { "setupRender", "^controls\\.LevelRenderer\\.setupRender," }, { "shiftHue", "^controls\\.LevelRenderer\\.shiftHue," },
            { "shouldShowEntityOutlines", "^controls\\.LevelRenderer\\.shouldShowEntityOutlines," }, { "updateGlobalBlockEntities", "^controls\\.LevelRenderer\\.updateGlobalBlockEntities," },
            { "renderSky", "^sky\\..*/(sky|sun|moon|sunrise|stars|where the stars are|below the horizon)$" }, { "createStars", "^sky\\..*/where the stars are$" }, { "drawStars", "^sky\\..*/where the stars are$" }, { "createLightSky", "^sky\\..*/sky$" }, { "createDarkSky", "^sky\\..*/below the horizon$" }, { "renderEndSky", "^sky\\..*the_end.*/sky$" },
            { "renderHitOutline", "^overlays\\..*/outline$" }, { "renderShape", "^overlays\\..*/outline$" }, { "renderWorldBorder", "^overlays\\.the border, " }, { "levelEvent", "^level-events\\." }, { "shootParticles", "^level-events\\.level event (2000|2010) " },
            { "globalLevelEvent", "^block-sounds\\.level event (1023|1028|1038)/" } };
        for (String[] w : sky) add("sky renderer", "LevelRenderer." + w[0], "net/minecraft/client/renderer/LevelRenderer." + w[0], w[1]);
        // `PistonHeadRenderer` is asked among the pistons, not the block entities.
        add("block entity renderer", "piston", "net/minecraft/client/renderer/blockentity/PistonHeadRenderer", "^pistons\\..*how it is drawn$");
        add("block entity renderer", "structure_block", "net/minecraft/client/renderer/blockentity/StructureBlockRenderer", "^controls\\.structure_block,");
        add("item model", "air", "assets/minecraft/models/item/air.json", "^controls\\.item model air,");
        add("particle", "elder_guardian", "net/minecraft/client/particle/ParticleEngine.register", "^controls\\.particle elder_guardian,");
        add("level event", "animation_vault_activate 3015, heard", "net/minecraft/client/renderer/LevelRenderer.levelEvent", "^controls\\.level event 3015,");
        add("level event", "dripstone_drip 1504, heard", "net/minecraft/client/renderer/LevelRenderer.levelEvent", "^controls\\.level event 1504,");
        add("screen", "OptimizeWorldScreen", "net/minecraft/client/gui/screens/worldselection/OptimizeWorldScreen", "^controls\\.OptimizeWorldScreen,");
        add("screen", "ShareToLanScreen", "net/minecraft/client/gui/screens/ShareToLanScreen", "^controls\\.ShareToLanScreen,");
        methods("camera effect", net.minecraft.client.renderer.GameRenderer.class, "");
        String[][] view = { { "bobView", "stride" }, { "bobHurt", "blow" }, { "tickFov", "width of the view" }, { "getFov", "width of the view" }, { "getNightVisionScale", "night vision" }, { "getDarkenWorldAmount", "a boss's darkness" },
            { "displayItemActivation", "a used totem" }, { "renderItemActivationAnimation", "a used totem" }, { "renderConfusionOverlay", "nausea" }, { "checkEntityPostEffect", "through another's eyes" } };
        for (String[] v : view) add("camera effect", "GameRenderer." + v[0], path(net.minecraft.client.renderer.GameRenderer.class) + "." + v[0], "^camera\\." + v[1] + ": ");
        add("camera effect", "GameRenderer.renderItemInHand", path(net.minecraft.client.renderer.GameRenderer.class) + ".renderItemInHand", "^hands\\.");
        add("camera effect", "GameRenderer.pick", path(net.minecraft.client.renderer.GameRenderer.class) + ".pick", "^controls\\.GameRenderer\\.pick,");
        lines.keySet().removeIf(k -> k.startsWith("camera effect\t") && !k.matches("(?i)camera effect\tGameRenderer\\.(getFov|tickFov|bobHurt|bobView|getNightVisionScale|getDarkenWorldAmount|displayItemActivation|renderItemActivationAnimation|renderConfusionOverlay|renderItemInHand|pick|checkEntityPostEffect)\t.*"));
    }

    // ---- keys and options, as the game writes them to options.txt ----
    static void options() throws Exception {
        Class<?> access = Class.forName("net.minecraft.client.Options$FieldAccess");
        Object visitor = Proxy.newProxyInstance(access.getClassLoader(), new Class<?>[] { access }, (proxy, method, args) -> {
            String name = (String) args[0];
            String proof = "^options\\." + quote(name) + ",";
            if (name.startsWith("key_")) add("key", name.substring(4), "net/minecraft/client/Options.keyMappings", proof);
            else add("option", name, "net/minecraft/client/Options." + name, proof);
            return method.getReturnType() == void.class ? null : args[1];
        });
        Method process = Options.class.getDeclaredMethod("processOptions", access);
        process.setAccessible(true);
        process.invoke(Vanilla.minecraft.options, visitor);
        for (Method m : net.minecraft.client.MouseHandler.class.getDeclaredMethods()) if (!m.isSynthetic() && !m.getName().startsWith("lambda$"))
            add("control", "MouseHandler." + m.getName(), path(net.minecraft.client.MouseHandler.class) + "." + m.getName(), "^controls\\.MouseHandler\\." + quote(m.getName()) + ",");
        for (Method m : net.minecraft.client.KeyboardHandler.class.getDeclaredMethods()) if (!m.isSynthetic() && !m.getName().startsWith("lambda$"))
            add("control", "KeyboardHandler." + m.getName(), path(net.minecraft.client.KeyboardHandler.class) + "." + m.getName(), "^controls\\.KeyboardHandler\\." + quote(m.getName()) + ",");
    }

    // ---- what the client does before the server says so ----
    static final String[] BLOCK_USE = { "useWithoutItem", "useItemOn", "attack", "playerWillDestroy", "getStateForPlacement" };
    static final String[] ITEM_USE = { "use", "useOn", "interactLivingEntity", "releaseUsing", "onUseTick", "finishUsingItem", "getUseDuration", "getDestroySpeed", "canAttackBlock", "overrideStackedOnOther", "overrideOtherStackedOnMe" };
    static final String[] TOUCH = { "entityInside", "stepOn", "fallOn", "updateEntityAfterFallOn" };
    static final String[] MOVE = { "travel", "aiStep", "tick", "move", "jumpFromGround", "getJumpPower", "getJumpBoostPower", "getBlockSpeedFactor", "getBlockJumpFactor", "maybeBackOffFromEdge", "handleOnClimbable", "onClimbable", "jumpInLiquid", "goDownInWater", "travelRidden", "getFlyingSpeed", "updateSwimming", "updateInWaterStateAndDoFluidPushing", "updateFluidOnEyes", "checkInsideBlocks", "collide", "isHorizontalCollisionMinor", "push", "knockback", "serverAiStep", "updateFallFlying", "maxUpStep", "getGravity", "handleRelativeFrictionAndCalculateMovement", "getFrictionInfluencedSpeed", "updatePlayerPose", "moveRelative", "getInputVector", "spawnSprintParticle", "makeStuckInBlock", "bubbleColumn", "onInsideBubbleColumn", "onAboveBubbleCol", "lavaHurt", "playStepSound" };
    static void predicted() {
        for (Method m : net.minecraft.client.multiplayer.MultiPlayerGameMode.class.getDeclaredMethods()) if (!m.isSynthetic() && !m.getName().startsWith("lambda$"))
            add("predicted action", "MultiPlayerGameMode." + m.getName(), path(net.minecraft.client.multiplayer.MultiPlayerGameMode.class) + "." + m.getName(), GAME_MODE.getOrDefault(m.getName(), ""));
        for (Block b : BuiltInRegistries.BLOCK) {
            String name = id(BuiltInRegistries.BLOCK.getKey(b));
            for (String m : BLOCK_USE) { Class<?> own = owner(b.getClass(), Block.class, m); if (own != null && own != BlockBehaviour.class) add("predicted action", "block " + name + " " + m, path(own) + "." + m, "^(uses|controls)\\." + quote("block " + name + " " + m) + ","); }
            for (String m : TOUCH) { Class<?> own = owner(b.getClass(), Block.class, m); if (own != null && own != BlockBehaviour.class) add("movement rule", "block " + name + " " + m, path(own) + "." + m); }
            if (b.getFriction() != 0.6f) add("movement rule", "block " + name + " friction " + b.getFriction(), "net/minecraft/world/level/block/Block.getFriction");
            if (b.getSpeedFactor() != 1f) add("movement rule", "block " + name + " speed " + b.getSpeedFactor(), "net/minecraft/world/level/block/Block.getSpeedFactor");
            if (b.getJumpFactor() != 1f) add("movement rule", "block " + name + " jump " + b.getJumpFactor(), "net/minecraft/world/level/block/Block.getJumpFactor");
        }
        for (var item : BuiltInRegistries.ITEM) {
            String name = id(BuiltInRegistries.ITEM.getKey(item));
            for (String m : ITEM_USE) { Class<?> own = owner(item.getClass(), net.minecraft.world.item.Item.class, m); if (own != null) add("predicted action", "item " + name + " " + m, path(own) + "." + m, "^(uses|controls)\\." + quote("item " + name + " " + m) + ","); }
        }
        Set<String> move = Set.of(MOVE);
        for (Class<?> c : new Class<?>[] { net.minecraft.world.entity.Entity.class, net.minecraft.world.entity.LivingEntity.class, net.minecraft.world.entity.player.Player.class, net.minecraft.client.player.LocalPlayer.class, net.minecraft.world.entity.vehicle.Boat.class, net.minecraft.world.entity.vehicle.AbstractMinecart.class, net.minecraft.world.entity.animal.horse.AbstractHorse.class, net.minecraft.world.entity.animal.camel.Camel.class, net.minecraft.world.entity.animal.Pig.class, net.minecraft.world.entity.monster.Strider.class })
            for (Method m : c.getDeclaredMethods()) if (!m.isSynthetic() && move.contains(m.getName())) add("movement rule", simple(c) + "." + m.getName(), path(c) + "." + m.getName());
        methods("movement rule", net.minecraft.client.player.KeyboardInput.class, "");
    }

    // ---- screens, HUD, and the kinds of file a pack may hold ----
    static void screensAndPacks(Path jar) throws Exception {
        methods("hud element", net.minecraft.client.gui.Gui.class, "");
        // The states each part of the HUD is asked in; a part without any is asked nowhere yet.
        String hearts = "((absorbing|frozen|hardcore|poisoned|withered) )*hearts at ";
        String[][] hud = { { "render", "" }, { "renderArmor", "armour at " }, { "renderFood", "food " }, { "renderHeart", hearts }, { "renderHearts", hearts }, { "renderPlayerHealth", hearts + "|armour at |food |air at " }, { "renderEffects", "effects? " },
            { "renderExperienceBar", "level " }, { "renderExperienceLevel", "level " }, { "renderChat", "(a long line of |[0-9]+ lines of )?chat" }, { "renderScoreboardSidebar", "[0-9]+ scores" }, { "renderOverlayMessage", "word over the bar " },
            { "renderTitle", "title " }, { "renderSelectedItemName", "name (of|given) " }, { "renderHotbarAndDecorations", "full bar|slot |level |survival|creative|spectator" }, { "renderItemHotbar", "full bar|slot |(something|many) in the other hand" }, { "renderSlot", "full bar|cooling down |worn by " },
            { "renderTextureOverlay", "through a pumpkin|freezing " }, { "renderCameraOverlays", "through a pumpkin|through a spyglass|freezing " }, { "renderCrosshair", "survival|creative|spectator|cooling down " },
            { "renderSpyglassOverlay", "through a spyglass" } };
        for (String[] h : hud) add("hud element", "Gui." + h[0], path(net.minecraft.client.gui.Gui.class) + "." + h[0], "^ui\\.HUD: (" + h[1] + ")");
        add("hud element", "Gui.renderVignette", path(net.minecraft.client.gui.Gui.class) + ".renderVignette", "^ui\\.HUD: .*/vignette");
        for (String extra : new String[] { "renderDemoOverlay", "renderSavingIndicator", "renderPortalOverlay", "renderSleepOverlay", "renderTabList", "renderVehicleHealth", "renderJumpMeter" })
            add("hud element", "Gui." + extra, path(net.minecraft.client.gui.Gui.class) + "." + extra, "^controls\\.Gui\\." + extra + ",");
        lines.keySet().removeIf(k -> k.startsWith("hud element\t") && !k.startsWith("hud element\tGui.render"));
        try (var zip = new ZipFile(jar.toFile())) {
            for (var e : zip.stream().toList()) {
                String n = e.getName();
                if (n.startsWith("net/minecraft/client/gui/screens/") && n.endsWith(".class") && !n.contains("$")) {
                    Class<?> c = Class.forName(n.substring(0, n.length() - 6).replace('/', '.'), false, AskList.class.getClassLoader());
                    if (net.minecraft.client.gui.screens.Screen.class.isAssignableFrom(c) && !Modifier.isAbstract(c.getModifiers())) add("screen", simple(c), path(c), "^ui\\." + quote(simple(c)) + "[$:]");
                }
                if (e.isDirectory()) continue;
                if (n.startsWith("assets/minecraft/")) {
                    String[] p = n.substring(17).split("/");
                    pack(p.length == 1 ? p[0] : p.length == 2 ? p[0] : p[0] + "/" + p[1]);
                }
            }
        }
        pack("sounds.json");
        pack("sounds");
        // Only client-synchronized data pack kinds (RegistryDataLoader.SYNCHRONIZED_REGISTRIES plus tags, recipe, advancement);
        // server-only worldgen, dimension, loot_table, function, and structure packs are never sent to a vanilla 1.21.1 client.
        for (var r : RegistryDataLoader.SYNCHRONIZED_REGISTRIES) {
            String kind = r.key().location().getPath();
            add("data pack kind", kind, "net/minecraft/resources/RegistryDataLoader", "^registries\\." + quote(kind) + "/");
        }
        add("data pack kind", "tags", "net/minecraft/tags/TagLoader", "^handles\\.handles (play|configuration)/update_tags, ");
        add("data pack kind", "recipe", "net/minecraft/world/item/crafting/RecipeManager", "^handles\\.handles play/update_recipes, ");
        add("data pack kind", "advancement", "net/minecraft/server/ServerAdvancementManager", "^handles\\.handles play/update_advancements, ");
    }

    static void pack(String kind) { add("resource pack kind", kind, "assets/minecraft", "^packs\\." + quote(kind) + "/"); }

    public static void main(String[] args) throws Exception {
        Vanilla.start();
        AskEntities.stage = Stage.start();
        var mc = Vanilla.minecraft;
        packets("handshake", net.minecraft.network.protocol.handshake.HandshakeProtocols.SERVERBOUND_TEMPLATE);
        packets("status", net.minecraft.network.protocol.status.StatusProtocols.SERVERBOUND_TEMPLATE);
        packets("status", net.minecraft.network.protocol.status.StatusProtocols.CLIENTBOUND_TEMPLATE);
        packets("login", net.minecraft.network.protocol.login.LoginProtocols.SERVERBOUND_TEMPLATE);
        packets("login", net.minecraft.network.protocol.login.LoginProtocols.CLIENTBOUND_TEMPLATE);
        packets("configuration", net.minecraft.network.protocol.configuration.ConfigurationProtocols.SERVERBOUND_TEMPLATE);
        packets("configuration", net.minecraft.network.protocol.configuration.ConfigurationProtocols.CLIENTBOUND_TEMPLATE);
        packets("play", net.minecraft.network.protocol.game.GameProtocols.SERVERBOUND_TEMPLATE);
        packets("play", net.minecraft.network.protocol.game.GameProtocols.CLIENTBOUND_TEMPLATE);
        renderers();
        blocksAndItems();
        blocksAtWork();
        sounds();
        air();
        options();
        predicted();
        screensAndPacks(Path.of(args[1]));
        try (var out = new PrintWriter(new OutputStreamWriter(new GZIPOutputStream(Files.newOutputStream(Path.of(args[0]))), "UTF-8"))) {
            lines.forEach((k, v) -> out.print(k + "\t" + v + "\n"));
        }
        System.out.println(lines.size() + " things");
        System.exit(0);
    }
}
