import io.netty.buffer.Unpooled;
import java.io.*;
import java.nio.file.*;
import java.util.*;
import java.util.function.Supplier;
import java.util.zip.GZIPOutputStream;
import net.minecraft.client.ClientRecipeBook;
import net.minecraft.client.gui.Gui;
import net.minecraft.client.multiplayer.ClientPacketListener;
import net.minecraft.client.player.LocalPlayer;
import net.minecraft.core.BlockPos;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.network.ProtocolInfo;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.chat.Component;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.game.*;
import net.minecraft.stats.StatsCounter;
import net.minecraft.world.entity.player.Abilities;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.border.WorldBorder;

/** What the client holds after each thing the server says: every packet written by vanilla's own class and codec,
 *  handled by vanilla's own listener, and the values it left read back as words. */
public class AskHandles {
    static ProtocolInfo<ClientGamePacketListener> play;
    static Stage stage;
    static ProtocolInfo<net.minecraft.network.protocol.game.ServerGamePacketListener> answers;
    static final List<Packet<?>> replied = new ArrayList<>();
    static LocalPlayer me;
    static Gui gui;
    static int cases;
    static String disconnected;
    static int suggested;
    static Supplier<List<String>> keeps = List::of;
    /** Nothing is read aloud: what a narrator would say is not what a packet leaves behind. */
    static final class Quiet extends net.minecraft.client.GameNarrator {
        Quiet() { super(null); }
        @Override public void sayNow(Component what) {}
        @Override public void sayChat(Component what) {}
        @Override public boolean isActive() { return false; }
    }
    static final class QuietChat extends net.minecraft.client.gui.components.ChatComponent {
        QuietChat() { super(null); }
        @Override public void addMessage(Component msg) {}
        @Override public void addMessage(Component msg, net.minecraft.network.chat.MessageSignature sig, net.minecraft.client.GuiMessageTag tag) {}
    }
    static final ByteArrayOutputStream askedBytes = new ByteArrayOutputStream(), saidBytes = new ByteArrayOutputStream();
    static final DataOutputStream asked = new DataOutputStream(askedBytes), said = new DataOutputStream(saidBytes);

    public static void main(String[] args) throws Exception {
        Vanilla.start();
        stage = Stage.start();
        stage.real = true;
        var mc = Vanilla.minecraft;
        var access = (RegistryAccess) Vanilla.get(Stage.connection, ClientPacketListener.class, "registryAccess");
        play = GameProtocols.CLIENTBOUND_TEMPLATE.bind(RegistryFriendlyByteBuf.decorator(access));
        Vanilla.set(Stage.connection, ClientPacketListener.class, "localGameProfile", new com.mojang.authlib.GameProfile(new UUID(0, 0), "Steve"));
        me = new LocalPlayer(mc, stage, Stage.connection, new StatsCounter(), new ClientRecipeBook(), false, false);
        var mode = Vanilla.blank(net.minecraft.client.multiplayer.MultiPlayerGameMode.class);
        Vanilla.set(mode, mode.getClass(), "minecraft", mc);
        Vanilla.set(mode, mode.getClass(), "connection", Stage.connection);
        Vanilla.set(mode, mode.getClass(), "localPlayerMode", net.minecraft.world.level.GameType.SURVIVAL);
        var telemetry = Vanilla.blank(net.minecraft.client.telemetry.WorldSessionTelemetryManager.class);
        Vanilla.set(telemetry, telemetry.getClass(), "worldUnloadEvent", Vanilla.blank(net.minecraft.client.telemetry.events.WorldUnloadEvent.class));
        Vanilla.set(telemetry, telemetry.getClass(), "worldLoadEvent", Vanilla.blank(net.minecraft.client.telemetry.events.WorldLoadEvent.class));
        Vanilla.set(Stage.connection, ClientPacketListener.class, "telemetryManager", telemetry);
        // What the listener sends back, kept in place of a socket.
        answers = net.minecraft.network.protocol.game.GameProtocols.SERVERBOUND_TEMPLATE.bind(RegistryFriendlyByteBuf.decorator(access));
        Vanilla.set(Stage.connection, net.minecraft.client.multiplayer.ClientCommonPacketListenerImpl.class, "connection", new net.minecraft.network.Connection(net.minecraft.network.protocol.PacketFlow.CLIENTBOUND) {
            @Override public void send(Packet<?> packet) { replied.add(packet); }
            @Override public void disconnect(Component why) { disconnected = why.getString(); }
        });
        gui = Vanilla.blank(Gui.class);
        var tab = Vanilla.blank(net.minecraft.client.gui.components.PlayerTabOverlay.class);
        Vanilla.set(gui, Gui.class, "tabList", tab);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "player", me);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "level", stage);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "gameMode", mode);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "gui", gui);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "tutorial", Vanilla.blank(net.minecraft.client.tutorial.Tutorial.class));

        for (float[] v : new float[][] { { 20, 20, 5 }, { 0.5f, 3, 0 }, { 13.25f, 17, 12.5f }, { 0, 0, 0 } })
            say("set_health", new ClientboundSetHealthPacket(v[0], (int) v[1], v[2]), () -> List.of("health " + part(me.getHealth()), "food " + me.getFoodData().getFoodLevel(), "saturation " + part(me.getFoodData().getSaturationLevel())));
        for (float[] v : new float[][] { { 0, 0, 0 }, { 0.5f, 45, 7 }, { 0.999f, 100000, 120 } })
            say("set_experience", new ClientboundSetExperiencePacket(v[0], (int) v[1], (int) v[2]), () -> List.of("progress " + part(me.experienceProgress), "level " + me.experienceLevel, "total " + me.totalExperience));
        for (int slot : new int[] { 0, 3, 8, 5 })
            say("set_carried_item", new ClientboundSetCarriedItemPacket(slot), () -> List.of("slot " + me.getInventory().selected));
        for (var d : net.minecraft.world.Difficulty.values()) for (boolean locked : new boolean[] { false, true })
            say("change_difficulty", new ClientboundChangeDifficultyPacket(d, locked), () -> List.of("difficulty " + stage.getLevelData().getDifficulty().getId(), "locked " + flag(stage.getLevelData().isDifficultyLocked())));
        for (int bits = 0; bits < 16; bits += 3) {
            var a = new Abilities();
            a.invulnerable = (bits & 1) != 0; a.flying = (bits & 2) != 0; a.mayfly = (bits & 4) != 0; a.instabuild = (bits & 8) != 0;
            a.setFlyingSpeed(0.05f + bits * 0.01f);
            a.setWalkingSpeed(0.1f + bits * 0.01f);
            say("player_abilities", new ClientboundPlayerAbilitiesPacket(a), () -> List.of("invulnerable " + flag(me.getAbilities().invulnerable), "flying " + flag(me.getAbilities().flying), "mayfly " + flag(me.getAbilities().mayfly), "instabuild " + flag(me.getAbilities().instabuild), "fly " + part(me.getAbilities().getFlyingSpeed()), "walk " + part(me.getAbilities().getWalkingSpeed())));
        }
        for (int[] c : new int[][] { { 0, 0, 0 }, { -30000, -60, 29999 }, { 12, 319, -7 } })
            say("set_default_spawn_position", new ClientboundSetDefaultSpawnPositionPacket(new BlockPos(c[0], c[1], c[2]), 90f), () -> { var p = stage.getSharedSpawnPos(); return List.of("spawn " + p.getX() + " " + p.getY() + " " + p.getZ()); });
        for (int n : new int[] { 2, 5, 12, 32 })
            say("set_simulation_distance", new ClientboundSetSimulationDistancePacket(n), () -> List.of("simulation " + stage.getServerSimulationDistance()));
        for (long[] t : new long[][] { { 0, 0 }, { 123456, 6000 }, { 5000000000L, -18000 }, { 24000, 13000 } })
            say("set_time", new ClientboundSetTimePacket(t[0], Math.abs(t[1]), t[1] >= 0), () -> List.of("age " + stage.getGameTime(), "day " + Math.abs(stage.getDayTime())));
        for (String w : new String[] { "Hello", "", "Stone §a of the North", "日本語 ✓" }) {
            say("set_title_text", new ClientboundSetTitleTextPacket(Component.literal(w)), () -> List.of("title " + words("title")));
            say("set_subtitle_text", new ClientboundSetSubtitleTextPacket(Component.literal(w)), () -> List.of("subtitle " + words("subtitle")));
            say("set_action_bar_text", new ClientboundSetActionBarTextPacket(Component.literal(w)), () -> List.of("action " + words("overlayMessageString")));
            say("tab_list", new ClientboundTabListPacket(Component.literal(w), Component.literal("foot " + w)), () -> List.of("header " + tabbed(tab, "header"), "footer " + tabbed(tab, "footer")));
        }
        for (int[] t : new int[][] { { 10, 70, 20 }, { 0, 1, 0 }, { 100, 200, 300 } })
            say("set_titles_animation", new ClientboundSetTitlesAnimationPacket(t[0], t[1], t[2]), () -> List.of("in " + field("titleFadeInTime"), "stay " + field("titleStayTime"), "out " + field("titleFadeOutTime")));
        for (float level : new float[] { 0, 0.25f, 1 }) {
            say("game_event", new ClientboundGameEventPacket(ClientboundGameEventPacket.RAIN_LEVEL_CHANGE, level), () -> List.of("rain " + part(stage.getRainLevel(1))));
        }
        // A change of mode, and everything the game mode then answers about the player.
        for (int mode2 : new int[] { 1, 2, 3, 0, 0, 1, 0, 3, 1 })
            say("game_event", new ClientboundGameEventPacket(ClientboundGameEventPacket.CHANGE_GAME_MODE, mode2), () -> List.of("mode " + mode.getPlayerMode().getId(),
                "before " + (mode.getPreviousPlayerMode() == null ? -1 : mode.getPreviousPlayerMode().getId()), "hurt " + flag(mode.canHurtPlayer()), "experience " + flag(mode.hasExperience()),
                "infinite " + flag(mode.hasInfiniteItems()), "misses " + flag(mode.hasMissTime()), "flies " + flag(mode.isAlwaysFlying()),
                "invulnerable " + flag(me.getAbilities().invulnerable), "flying " + flag(me.getAbilities().flying), "mayfly " + flag(me.getAbilities().mayfly), "instabuild " + flag(me.getAbilities().instabuild)));
        for (int[] c : new int[][] { { 0, 0 }, { 7, -3 }, { -1875000, 1875000 } })
            say("set_chunk_cache_center", new ClientboundSetChunkCacheCenterPacket(c[0], c[1]), () -> { try { var store = Vanilla.get(stage.getChunkSource(), net.minecraft.client.multiplayer.ClientChunkCache.class, "storage"); return List.of("center " + centre(store, "viewCenterX") + " " + centre(store, "viewCenterZ")); } catch (Exception e) { throw new RuntimeException(e); } });
        var border = new WorldBorder();
        for (double[] b : new double[][] { { 0, 0, 100 }, { 100.5, -200.25, 59999968 }, { -7, 9, 1 } }) {
            border.setCenter(b[0], b[1]);
            border.setSize(b[2]);
            Supplier<List<String>> read = () -> { var w = stage.getWorldBorder(); return List.of("x " + part(w.getCenterX()), "z " + part(w.getCenterZ()), "size " + part(w.getSize())); };
            say("set_border_center", new ClientboundSetBorderCenterPacket(border), read);
            say("set_border_size", new ClientboundSetBorderSizePacket(border), read);
            say("initialize_border", new ClientboundInitializeBorderPacket(border), read);
        }
        String[] stacks = { "stone", "diamond_sword", "egg", "air" };
        for (int i = 0; i < stacks.length; i++) {
            var item = BuiltInRegistries.ITEM.get(net.minecraft.resources.ResourceLocation.withDefaultNamespace(stacks[i]));
            int count = item == Items.AIR ? 0 : 1 + i * 2;
            if (item == Items.DIAMOND_SWORD) count = 1;
            var stack = new ItemStack(item, count);
            say("container_set_slot", new ClientboundContainerSetSlotPacket(0, i, 36 + i, stack), () -> List.of("slots " + slots()));
            var all = net.minecraft.core.NonNullList.withSize(46, ItemStack.EMPTY);
            all.set(5 + i, stack.copy());
            all.set(44 - i, stack.copy());
            say("container_set_content", new ClientboundContainerSetContentPacket(0, 10 + i, all, ItemStack.EMPTY), () -> List.of("slots " + slots()));
        }

        // Nine chunks of air about the origin for the blocks and entities said next.
        var chunks = Vanilla.get(stage.getChunkSource(), net.minecraft.client.multiplayer.ClientChunkCache.class, "storage");
                new ClientboundSetChunkCacheCenterPacket(0, 0).handle(Stage.connection);
        @SuppressWarnings("unchecked") var held = (java.util.concurrent.atomic.AtomicReferenceArray<net.minecraft.world.level.chunk.LevelChunk>) Vanilla.get(chunks, chunks.getClass(), "chunks");
        for (int cz = -1; cz < 2; cz++) for (int cx = -1; cx < 2; cx++) held.set((Integer) Vanilla.call(chunks.getClass(), chunks, "getIndex", cx, cz), new net.minecraft.world.level.chunk.LevelChunk(stage, new net.minecraft.world.level.ChunkPos(cx, cz)));
        var put = new ArrayList<BlockPos>();
        Supplier<List<String>> cells = () -> { var all = new StringBuilder("cells"); for (var p : put) all.append(' ').append(p.getX()).append(',').append(p.getY()).append(',').append(p.getZ()).append(':').append(Block.getId(stage.getBlockState(p))); return List.of(all.toString()); };
        Block[] blocks = { Blocks.STONE, Blocks.OAK_STAIRS, Blocks.WATER, Blocks.AIR, Blocks.REDSTONE_WIRE };
        for (int i = 0; i < blocks.length; i++) {
            var at = new BlockPos(i - 2, 64 + i, 2 - i);
            put.clear(); put.add(at);
            for (var q : put) Collections.addAll(ABOUT, q.getX(), q.getY(), q.getZ());
            say("block_update", new ClientboundBlockUpdatePacket(at, blocks[i].defaultBlockState()), cells);
        }
        for (int n = 1; n <= 4; n++) {
            var offsets = new it.unimi.dsi.fastutil.shorts.ShortOpenHashSet();
            var section = new net.minecraft.world.level.chunk.LevelChunkSection(access.registryOrThrow(net.minecraft.core.registries.Registries.BIOME));
            put.clear();
            for (int i = 0; i < n * 3; i++) {
                int x = (i * 5 + n) % 16, y = (i * 3) % 16, z = (i * 7 + 2) % 16;
                section.setBlockState(x, y, z, blocks[(i + n) % blocks.length].defaultBlockState());
                offsets.add((short) (x << 8 | z << 4 | y));
                put.add(new BlockPos(x, 64 + y, z));
            }
            for (var q : put) Collections.addAll(ABOUT, q.getX(), q.getY(), q.getZ());
            say("section_blocks_update", new ClientboundSectionBlocksUpdatePacket(net.minecraft.core.SectionPos.of(0, 4, 0), offsets, section), cells);
        }
        var kinds = List.of(net.minecraft.world.entity.EntityType.PIG, net.minecraft.world.entity.EntityType.ZOMBIE, net.minecraft.world.entity.EntityType.ARMOR_STAND, net.minecraft.world.entity.EntityType.COW);
        int[] ids = { 7, 8, 1000, 40000 };
        for (int i = 0; i < kinds.size(); i++) {
            int id = ids[i];
            double x = 1.5 + i, y = 70.25, z = -3.75 + i;
            float yaw = new float[] { 0, 90, 180, 270 }[i], pitch = new float[] { 0, 45, -45, 0 }[i];
            var type = kinds.get(i);
            Supplier<List<String>> read = () -> {
                var e = stage.getEntity(id);
                if (e == null) return List.of("present 0");
                return List.of("present 1", "type " + BuiltInRegistries.ENTITY_TYPE.getId(e.getType()), "at " + part(e.getX()) + " " + part(e.getY()) + " " + part(e.getZ()), "yaw " + Math.floorMod(Math.round(e.getYRot()), 360), "pitch " + Math.round(e.getXRot()));
            };
            ABOUT.add(id);
            say("add_entity", new ClientboundAddEntityPacket(id, new UUID(1, id), x, y, z, pitch, yaw, type, 0, net.minecraft.world.phys.Vec3.ZERO, yaw), read);
            ABOUT.add(id);
            say("remove_entities", new ClientboundRemoveEntitiesPacket(id), read);
        }
        var overlay = new net.minecraft.client.gui.components.BossHealthOverlay(mc);
        Vanilla.set(gui, Gui.class, "bossOverlay", overlay);
        int boss = 0;
        for (var colour : net.minecraft.world.BossEvent.BossBarColor.values()) {
            var bars = net.minecraft.world.BossEvent.BossBarOverlay.values();
            var event = new net.minecraft.server.level.ServerBossEvent(Component.literal("Boss " + colour.getName()), colour, bars[boss % bars.length]);
            event.setProgress(boss / 7f);
            boss++;
            Supplier<List<String>> read = () -> {
                try {
                    var f = overlay.getClass().getDeclaredField("events"); f.setAccessible(true);
                    var b = (net.minecraft.world.BossEvent) ((Map<?, ?>) f.get(overlay)).get(event.getId());
                    return b == null ? List.of("name ") : List.of("name " + b.getName().getString(), "progress " + part(b.getProgress()), "colour " + b.getColor().ordinal(), "overlay " + b.getOverlay().ordinal());
                } catch (Exception e) { throw new RuntimeException(e); }
            };
            say("boss_event", ClientboundBossEventPacket.createAddPacket(event), read);
            say("boss_event", ClientboundBossEventPacket.createRemovePacket(event.getId()), read);
        }
        for (String name : new String[] { "ender_pearl", "chorus_fruit", "shield", "goat_horn" }) for (int ticks : new int[] { 20, 100 }) {
            var item = BuiltInRegistries.ITEM.get(net.minecraft.resources.ResourceLocation.withDefaultNamespace(name));
            ABOUT.add(BuiltInRegistries.ITEM.getId(item));
            say("cooldown", new ClientboundCooldownPacket(item, ticks), () -> List.of("cooling " + flag(me.getCooldowns().isOnCooldown(item)), "left " + part(me.getCooldowns().getCooldownPercent(item, 0))));
        }

        for (boolean reset : new boolean[] { false, true }) {
            say("set_title_text", new ClientboundSetTitleTextPacket(Component.literal("gone")), () -> List.of("title " + words("title")));
            say("clear_titles", new ClientboundClearTitlesPacket(reset), () -> List.of("title " + words("title"), "subtitle " + words("subtitle"), "in " + field("titleFadeInTime"), "stay " + field("titleStayTime"), "out " + field("titleFadeOutTime")));
        }
        for (int r : new int[] { 2, 8, 12, 32 })
            say("set_chunk_cache_radius", new ClientboundSetChunkCacheRadiusPacket(r), () -> {
                try { var f = ClientPacketListener.class.getDeclaredField("serverChunkRadius"); f.setAccessible(true); return List.of("radius " + f.get(Stage.connection)); } catch (Exception e) { throw new RuntimeException(e); }
            });

        // The sidebar as `Gui.displayScoreboardSidebar` reads the client's scoreboard.
        var board = new net.minecraft.world.scores.Scoreboard();
        Vanilla.set(Stage.connection, ClientPacketListener.class, "scoreboard", board);
        var server = new net.minecraft.world.scores.Scoreboard();
        var kills = server.addObjective("kills", net.minecraft.world.scores.criteria.ObjectiveCriteria.DUMMY, Component.literal("Kills"), net.minecraft.world.scores.criteria.ObjectiveCriteria.RenderType.INTEGER, false, null);
        var coins = server.addObjective("coins", net.minecraft.world.scores.criteria.ObjectiveCriteria.DUMMY, Component.literal("Coins of the North"), net.minecraft.world.scores.criteria.ObjectiveCriteria.RenderType.INTEGER, false, net.minecraft.network.chat.numbers.BlankFormat.INSTANCE);
        Supplier<List<String>> sidebar = () -> sidebar(board);
        say("set_objective", new ClientboundSetObjectivePacket(kills, 0), sidebar);
        say("set_objective", new ClientboundSetObjectivePacket(coins, 0), sidebar);
        say("set_display_objective", new ClientboundSetDisplayObjectivePacket(net.minecraft.world.scores.DisplaySlot.SIDEBAR, kills), sidebar);
        String[] owners = { "bob", "Alice", "carol", "#hidden", "dave" };
        for (int i = 0; i < 20; i++) {
            String who = i < owners.length ? owners[i] : "p" + i;
            var shown = i == 2 ? Optional.of((Component) Component.literal("Carol the Great")) : Optional.<Component>empty();
            var format = i == 4 ? Optional.of((net.minecraft.network.chat.numbers.NumberFormat) new net.minecraft.network.chat.numbers.FixedFormat(Component.literal("many"))) : Optional.<net.minecraft.network.chat.numbers.NumberFormat>empty();
            say("set_score", new ClientboundSetScorePacket(who, "kills", i % 3 * 7 - 1, shown, format), sidebar);
        }
        var team = new net.minecraft.world.scores.PlayerTeam(server, "red");
        team.setPlayerPrefix(Component.literal("[R] "));
        team.setPlayerSuffix(Component.literal(" *"));
        team.setColor(net.minecraft.ChatFormatting.RED);
        team.getPlayers().add("Alice");
        say("set_player_team", ClientboundSetPlayerTeamPacket.createAddOrModifyPacket(team, true), sidebar);
        say("set_player_team", ClientboundSetPlayerTeamPacket.createPlayerPacket(team, "bob", ClientboundSetPlayerTeamPacket.Action.ADD), sidebar);
        say("set_player_team", ClientboundSetPlayerTeamPacket.createPlayerPacket(team, "bob", ClientboundSetPlayerTeamPacket.Action.REMOVE), sidebar);
        say("set_player_team", ClientboundSetPlayerTeamPacket.createRemovePacket(team), sidebar);
        say("reset_score", new ClientboundResetScorePacket("bob", "kills"), sidebar);
        say("reset_score", new ClientboundResetScorePacket("Alice", null), sidebar);
        say("set_display_objective", new ClientboundSetDisplayObjectivePacket(net.minecraft.world.scores.DisplaySlot.SIDEBAR, coins), sidebar);
        say("set_score", new ClientboundSetScorePacket("bob", "coins", 5, Optional.empty(), Optional.empty()), sidebar);
        say("set_objective", new ClientboundSetObjectivePacket(coins, 1), sidebar);

        for (var p : put) Collections.addAll(ABOUT, p.getX(), p.getY(), p.getZ());
        put.clear();
        put.add(new BlockPos(3, 70, 5));
        ABOUT.clear();
        for (int[] c : new int[][] { { 0, 0 }, { -1, 1 } }) {
            var at = new BlockPos(c[0] * 16 + 3, 70, c[1] * 16 + 5);
            put.clear(); put.add(at);
            Collections.addAll(ABOUT, at.getX(), at.getY(), at.getZ());
            say("block_update", new ClientboundBlockUpdatePacket(at, Blocks.STONE.defaultBlockState()), cells);
            Collections.addAll(ABOUT, at.getX(), at.getY(), at.getZ());
            say("forget_level_chunk", new ClientboundForgetLevelChunkPacket(new net.minecraft.world.level.ChunkPos(c[0], c[1])), () -> List.of(cells.get().get(0).replace(":" + Block.getId(Blocks.VOID_AIR.defaultBlockState()), ":0")));
        }

        me.setId(99);
        stage.addEntity(me);
        Supplier<List<String>> effects = () -> {
            var all = new ArrayList<String>();
            for (var e : me.getActiveEffects())
                all.add(BuiltInRegistries.MOB_EFFECT.getId(e.getEffect().value()) + ":" + e.getAmplifier() + ":" + e.getDuration() + ":" + flag(e.showIcon()) + flag(e.isAmbient()));
            all.sort(Comparator.comparingInt(s -> Integer.parseInt(s.substring(0, s.indexOf(':')))));
            return List.of("effects " + String.join(" ", all));
        };
        var given = List.of(net.minecraft.world.effect.MobEffects.MOVEMENT_SPEED, net.minecraft.world.effect.MobEffects.NIGHT_VISION, net.minecraft.world.effect.MobEffects.ABSORPTION, net.minecraft.world.effect.MobEffects.DARKNESS, net.minecraft.world.effect.MobEffects.MOVEMENT_SPEED);
        for (int i = 0; i < given.size(); i++) {
            var instance = new net.minecraft.world.effect.MobEffectInstance(given.get(i), i == 3 ? -1 : 200 + i * 40, i % 3, i == 1, true, i != 2);
            say("update_mob_effect", new ClientboundUpdateMobEffectPacket(99, instance, false), effects);
        }
        for (var gone : List.of(given.get(1), given.get(0), given.get(3)))
            say("remove_mob_effect", new ClientboundRemoveMobEffectPacket(99, gone), effects);

        double[][] moves = { { 100.5, 64, -20.25, 90, 10, 0 }, { 1, 2, 3, 15, -5, 31 }, { -8, 0, 8, 0, 0, 5 }, { 0.125, 300, -0.5, -170, 80, 8 }, { 0, -1, 0, 30, 1, 18 } };
        for (int i = 0; i < moves.length; i++) {
            double[] m = moves[i];
            var relative = EnumSet.noneOf(net.minecraft.world.entity.RelativeMovement.class);
            for (var r : net.minecraft.world.entity.RelativeMovement.values()) if (((int) m[5] >> r.ordinal() & 1) != 0) relative.add(r);
            say("player_position", new ClientboundPlayerPositionPacket(m[0], m[1], m[2], (float) m[3], (float) m[4], relative, 7 + i), () -> List.of("at " + part(me.getX()) + " " + part(me.getY()) + " " + part(me.getZ()), "yaw " + part(me.getYRot()), "pitch " + part(me.getXRot())));
        }

        // Where the client is taking each entity the server moves.
        var moved = List.of(net.minecraft.world.entity.EntityType.PIG, net.minecraft.world.entity.EntityType.ZOMBIE, net.minecraft.world.entity.EntityType.COW);
        for (int i = 0; i < moved.size(); i++) {
            int id = 500 + i;
            Supplier<List<String>> read = () -> {
                var e = stage.getEntity(id);
                var head = e instanceof net.minecraft.world.entity.LivingEntity l ? headTo(l) : e.getYHeadRot();
                return List.of("to " + part(e.lerpTargetX()) + " " + part(e.lerpTargetY()) + " " + part(e.lerpTargetZ()), "turn " + Math.floorMod(Math.round(e.lerpTargetYRot()), 360), "tip " + Math.round(e.lerpTargetXRot()), "head " + Math.floorMod(Math.round(head), 360));
            };
            java.util.function.BiConsumer<String, Packet<? super ClientGamePacketListener>> ask = (name, packet) -> {
                try { ABOUT.add(id); say(name, packet, read); } catch (IOException x) { throw new UncheckedIOException(x); }
            };
            ask.accept("add_entity", new ClientboundAddEntityPacket(id, new UUID(2, id), 2.5, 70, 2.5, 0, 0, moved.get(i), 0, net.minecraft.world.phys.Vec3.ZERO, 0));
            ABOUT.clear();
            var at = stage.getEntity(id);
            ask.accept("move_entity_pos", new ClientboundMoveEntityPacket.Pos(id, (short) 4096, (short) 0, (short) -2048, true));
            ask.accept("move_entity_pos", new ClientboundMoveEntityPacket.Pos(id, (short) 1024, (short) 512, (short) 0, false));
            ask.accept("move_entity_pos_rot", new ClientboundMoveEntityPacket.PosRot(id, (short) -4096, (short) 0, (short) 4096, (byte) 64, (byte) 16, true));
            ask.accept("move_entity_rot", new ClientboundMoveEntityPacket.Rot(id, (byte) -64, (byte) -16, true));
            ask.accept("rotate_head", new ClientboundRotateHeadPacket(at, (byte) 32));
            for (double[] to : new double[][] { { 3, 70, 3 }, { 40.5, 80, -12 } }) {
                at.setPos(to[0], to[1], to[2]);
                var packet = new ClientboundTeleportEntityPacket(at);
                ask.accept("teleport_entity", packet);
            }
        }

        // Who the tab list holds.
        var people = new ArrayList<UUID>();
        Supplier<List<String>> listed = () -> {
            var lines = new ArrayList<String>();
            for (var p : Stage.connection.getOnlinePlayers())
                lines.add("who " + (p.getTabListDisplayName() == null ? p.getProfile().getName() : p.getTabListDisplayName().getString()) + " " + p.getGameMode().getId() + " " + p.getLatency() + " " + flag(Stage.connection.getListedOnlinePlayers().contains(p)));
            Collections.sort(lines);
            return lines;
        };
        // No sign-in service stands behind this client, so it has no keys to check a chat signature against.
        var keys = Vanilla.blank(com.mojang.authlib.yggdrasil.YggdrasilAuthenticationService.class);
        Vanilla.set(keys, keys.getClass(), "servicesKeySet", com.mojang.authlib.yggdrasil.ServicesKeySet.EMPTY);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "authenticationService", keys);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "playerSocialManager", new net.minecraft.client.gui.screens.social.PlayerSocialManager(mc, com.mojang.authlib.minecraft.UserApiService.OFFLINE));
        Vanilla.set(Stage.connection, ClientPacketListener.class, "playerInfoMap", new HashMap<UUID, net.minecraft.client.multiplayer.PlayerInfo>());
        Vanilla.set(Stage.connection, ClientPacketListener.class, "listedPlayers", new HashSet<net.minecraft.client.multiplayer.PlayerInfo>());
        String[] names = { "Alex", "bob", "Carol" };
        for (int i = 0; i < names.length; i++) {
            people.add(new UUID(3, i));
            var update = playerInfo(EnumSet.of(ClientboundPlayerInfoUpdatePacket.Action.ADD_PLAYER, ClientboundPlayerInfoUpdatePacket.Action.UPDATE_GAME_MODE, ClientboundPlayerInfoUpdatePacket.Action.UPDATE_LISTED, ClientboundPlayerInfoUpdatePacket.Action.UPDATE_LATENCY),
                new ClientboundPlayerInfoUpdatePacket.Entry(people.get(i), new com.mojang.authlib.GameProfile(people.get(i), names[i]), true, 40 + i * 200, net.minecraft.world.level.GameType.byId(i), null, null));
            say("player_info_update", update, listed);
        }
        say("player_info_update", playerInfo(EnumSet.of(ClientboundPlayerInfoUpdatePacket.Action.UPDATE_GAME_MODE, ClientboundPlayerInfoUpdatePacket.Action.UPDATE_LATENCY),
            new ClientboundPlayerInfoUpdatePacket.Entry(people.get(0), null, false, 999, net.minecraft.world.level.GameType.SPECTATOR, null, null)), listed);
        say("player_info_update", playerInfo(EnumSet.of(ClientboundPlayerInfoUpdatePacket.Action.UPDATE_LISTED, ClientboundPlayerInfoUpdatePacket.Action.UPDATE_DISPLAY_NAME),
            new ClientboundPlayerInfoUpdatePacket.Entry(people.get(1), null, false, 0, net.minecraft.world.level.GameType.SURVIVAL, Component.literal("Bob the Builder"), null)), listed);
        say("player_info_update", playerInfo(EnumSet.of(ClientboundPlayerInfoUpdatePacket.Action.UPDATE_DISPLAY_NAME),
            new ClientboundPlayerInfoUpdatePacket.Entry(people.get(1), null, false, 0, net.minecraft.world.level.GameType.SURVIVAL, null, null)), listed);
        say("player_info_remove", new ClientboundPlayerInfoRemovePacket(List.of(people.get(0))), listed);
        say("player_info_remove", new ClientboundPlayerInfoRemovePacket(List.of(people.get(1), people.get(2))), listed);

        // The statistics the server counts.
        var stats = new it.unimi.dsi.fastutil.objects.Object2IntOpenHashMap<net.minecraft.stats.Stat<?>>();
        stats.put(net.minecraft.stats.Stats.CUSTOM.get(net.minecraft.stats.Stats.JUMP), 12);
        stats.put(net.minecraft.stats.Stats.BLOCK_MINED.get(Blocks.STONE), 3000);
        stats.put(net.minecraft.stats.Stats.ENTITY_KILLED.get(net.minecraft.world.entity.EntityType.ZOMBIE), 7);
        say("award_stats", new ClientboundAwardStatsPacket(stats), () -> {
            var lines = new ArrayList<String>();
            for (var e : stats.object2IntEntrySet()) {
                var stat = e.getKey();
                lines.add("stat " + BuiltInRegistries.STAT_TYPE.getId(stat.getType()) + " " + statId(stat) + " " + me.getStats().getValue(stat));
            }
            Collections.sort(lines);
            return lines;
        });

        // A mob hurt, by each of the two ways the server says it.
        for (int i = 0; i < 2; i++) {
            int id = 600 + i;
            ABOUT.add(id);
            say("add_entity", new ClientboundAddEntityPacket(id, new UUID(4, id), 1.5, 70, 1.5, 0, 0, net.minecraft.world.entity.EntityType.ZOMBIE, 0, net.minecraft.world.phys.Vec3.ZERO, 0), () -> List.of());
            var e = (net.minecraft.world.entity.LivingEntity) stage.getEntity(id);
            ABOUT.add(id);
            if (i == 0) say("hurt_animation", new ClientboundHurtAnimationPacket(id, 90f), () -> List.of("hurt " + e.hurtTime));
            else say("damage_event", new ClientboundDamageEventPacket(e, stage.damageSources().generic()), () -> List.of("hurt " + e.hurtTime, "kick " + part(e.walkAnimation.speed(1))));
        }

        // How fast a blast and the server's own word leave the player going.
        Supplier<List<String>> going = () -> { var v = me.getDeltaMovement(); return List.of("speed " + part(v.x) + " " + part(v.y) + " " + part(v.z)); };
        me.setDeltaMovement(net.minecraft.world.phys.Vec3.ZERO);
        double[][] throwsAt = { { 0.5, 1.25, -0.25 }, { -3, 0, 2 }, { 0.125, -0.5, 0.0625 } };
        for (double[] t : throwsAt) {
            ABOUT.add(99);
            say("set_entity_motion", new ClientboundSetEntityMotionPacket(99, new net.minecraft.world.phys.Vec3(t[0], t[1], t[2])), going);
        }
        for (float[] k : new float[][] { { 0.25f, 0.5f, -1 }, { 0, 0, 0 }, { -0.75f, 0.125f, 0.5f } }) {
            ABOUT.add(99);
            say("explode", new ClientboundExplodePacket(200, 90, 200, 1.5f, List.of(), new net.minecraft.world.phys.Vec3(k[0], k[1], k[2]), net.minecraft.world.level.Explosion.BlockInteraction.KEEP,
                net.minecraft.core.particles.ParticleTypes.EXPLOSION, net.minecraft.core.particles.ParticleTypes.EXPLOSION_EMITTER, net.minecraft.sounds.SoundEvents.GENERIC_EXPLODE), going);
        }

        // What is left of what is picked up: a stack, an orb and a thing that is neither.
        var effects2 = Vanilla.blank(net.minecraft.client.particle.ParticleEngine.class);
        Vanilla.set(effects2, effects2.getClass(), "particlesToAdd", new ArrayDeque<net.minecraft.client.particle.Particle>());
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "particleEngine", effects2);
        for (int i = 0; i < 3; i++) {
            int id = 700 + i;
            Supplier<List<String>> left = () -> List.of("left " + (stage.getEntity(id) == null ? 0 : 1));
            if (i == 1) {
                ABOUT.add(id);
                var orb = new net.minecraft.network.FriendlyByteBuf(Unpooled.buffer());
                orb.writeVarInt(id); orb.writeDouble(2.5); orb.writeDouble(70.5); orb.writeDouble(-3.25); orb.writeShort(7);
                say("add_experience_orb", ClientboundAddExperienceOrbPacket.STREAM_CODEC.decode(orb), () -> {
                    var e = stage.getEntity(id);
                    return List.of("present " + (e == null ? 0 : 1), "at " + part(e.getX()) + " " + part(e.getY()) + " " + part(e.getZ()));
                });
            } else {
                ABOUT.add(id);
                say("add_entity", new ClientboundAddEntityPacket(id, new UUID(5, id), 1.5, 70, 1.5, 0, 0, i == 0 ? net.minecraft.world.entity.EntityType.ITEM : net.minecraft.world.entity.EntityType.PIG, 0, net.minecraft.world.phys.Vec3.ZERO, 0), () -> List.of());
            }
            if (i == 0) {
                var drop = new net.minecraft.world.entity.item.ItemEntity(stage, 1.5, 70, 1.5, new ItemStack(Items.STONE, 20));
                ABOUT.add(id);
                say("set_entity_data", new ClientboundSetEntityDataPacket(id, drop.getEntityData().getNonDefaultValues()), () -> List.of());
                for (int taken : new int[] { 5, 14, 1 }) { ABOUT.add(id); say("take_item_entity", new ClientboundTakeItemEntityPacket(id, 99, taken), left); }
            } else {
                ABOUT.add(id);
                say("take_item_entity", new ClientboundTakeItemEntityPacket(id, 99, 1), left);
            }
        }

        for (long n : new long[] { 0, 7, -1, 123456789012L })
            say("keep_alive", new net.minecraft.network.protocol.common.ClientboundKeepAlivePacket(n), () -> List.of());
        for (int n : new int[] { 0, 7, -1, 2000000000 })
            say("ping", new net.minecraft.network.protocol.common.ClientboundPingPacket(n), () -> List.of());

        // The sounds the server asks for, at a place, on an entity, and called off.
        var sounds = new ArrayList<String>();
        Stage.heard = sounds::add;
        Supplier<List<String>> heard = () -> { var all = List.copyOf(sounds); sounds.clear(); return all; };
        var events = List.of(net.minecraft.sounds.SoundEvents.NOTE_BLOCK_HARP, net.minecraft.core.Holder.direct(net.minecraft.sounds.SoundEvents.GENERIC_EXPLODE.value()),
            net.minecraft.core.Holder.direct(net.minecraft.sounds.SoundEvent.createVariableRangeEvent(net.minecraft.resources.ResourceLocation.withDefaultNamespace("block.stone.place"))));
        int n2 = 0;
        for (var event : events) for (var source : new net.minecraft.sounds.SoundSource[] { net.minecraft.sounds.SoundSource.RECORDS, net.minecraft.sounds.SoundSource.HOSTILE }) {
            n2++;
            say("sound", new ClientboundSoundPacket(event, source, 1.5 * n2, 70.125, -2.25 * n2, 0.25f * n2, 0.5f + 0.125f * n2, 77L * n2), heard);
        }
        ABOUT.add(820);
        say("add_entity", new ClientboundAddEntityPacket(820, new UUID(6, 1), 12.5, 66, -4.5, 0, 0, net.minecraft.world.entity.EntityType.PIG, 0, net.minecraft.world.phys.Vec3.ZERO, 0), () -> List.of());
        for (var event : events) {
            ABOUT.add(820);
            say("sound_entity", new ClientboundSoundEntityPacket(event, net.minecraft.sounds.SoundSource.NEUTRAL, stage.getEntity(820), 1.5f, 0.75f, 5L), heard);
        }
        Stage.heard = null;
        var ears = Vanilla.blank(Ears.class);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "soundManager", ears);
        var named = net.minecraft.resources.ResourceLocation.withDefaultNamespace("block.note_block.harp");
        var sources = new net.minecraft.sounds.SoundSource[] { null, net.minecraft.sounds.SoundSource.MUSIC };
        for (var name : new net.minecraft.resources.ResourceLocation[] { null, named }) for (var source : sources)
            say("stop_sound", new ClientboundStopSoundPacket(name, source), () -> List.of(ears.stopped));

        // Where the head is turned to when the server points it somewhere.
        Supplier<List<String>> turned = () -> List.of("yaw " + part(me.getYRot()), "pitch " + part(me.getXRot()));
        ABOUT.add(800);
        say("add_entity", new ClientboundAddEntityPacket(800, new UUID(6, 2), 30.5, 80, 12.5, 0, 0, net.minecraft.world.entity.EntityType.ZOMBIE, 0, net.minecraft.world.phys.Vec3.ZERO, 0), () -> List.of());
        var anchors = net.minecraft.commands.arguments.EntityAnchorArgument.Anchor.values();
        for (var from : anchors) {
            for (double[] to : new double[][] { { 100, 0, 0 }, { -3, 250, -90.5 }, { 0.5, -40, 7 } })
                say("player_look_at", new ClientboundPlayerLookAtPacket(from, to[0], to[1], to[2]), turned);
            for (var at : anchors) say("player_look_at", new ClientboundPlayerLookAtPacket(from, stage.getEntity(800), at), turned);
        }

        // The border as it begins to move, which is where it was.
        var moving = new WorldBorder();
        for (double[] w : new double[][] { { 100, 5000 }, { 4000, 10 } }) {
            moving.lerpSizeBetween(w[0], w[1], 3_600_000_000L);
            say("set_border_lerp_size", new ClientboundSetBorderLerpSizePacket(moving), () -> List.of("size " + Math.round(stage.getWorldBorder().getSize())));
        }

        // The configuration before play: the same answers over its own protocol, and which packs the client says it holds.
        for (long n : new long[] { 0, -1, 987654321L })
            configuring("keep_alive", new net.minecraft.network.protocol.common.ClientboundKeepAlivePacket(n), p -> p.handle(Stage.connection));
        for (int n : new int[] { 0, -1, 424242 })
            configuring("ping", new net.minecraft.network.protocol.common.ClientboundPingPacket(n), p -> p.handle(Stage.connection));
        var configuration = Vanilla.blank(net.minecraft.client.multiplayer.ClientConfigurationPacketListenerImpl.class);
        Vanilla.set(configuration, net.minecraft.client.multiplayer.ClientCommonPacketListenerImpl.class, "connection",
            Vanilla.get(Stage.connection, net.minecraft.client.multiplayer.ClientCommonPacketListenerImpl.class, "connection"));
        Vanilla.set(configuration, net.minecraft.client.multiplayer.ClientCommonPacketListenerImpl.class, "minecraft", mc);
        Vanilla.set(configuration, configuration.getClass(), "knownPacks", new net.minecraft.client.multiplayer.KnownPacksManager());
        var core = net.minecraft.server.packs.repository.KnownPack.vanilla("core");
        for (var offered : List.of(List.<net.minecraft.server.packs.repository.KnownPack>of(), List.of(core), List.of(new net.minecraft.server.packs.repository.KnownPack("mod", "extra", "1")),
                List.of(new net.minecraft.server.packs.repository.KnownPack("minecraft", "core", "1.20"))))
            configuring("select_known_packs", new net.minecraft.network.protocol.configuration.ClientboundSelectKnownPacks(offered), p -> p.handle(configuration));

        // Chunks arriving in batches: how many a tick the client asks for back. A batch this large is timed at the floor of
        // what the last ones took whatever the clock says, so the answer is the same every time it is asked.
        Vanilla.set(Stage.connection, ClientPacketListener.class, "chunkBatchSizeCalculator", new net.minecraft.client.multiplayer.ChunkBatchSizeCalculator());
        for (int n : new int[] { 0, 1_000_000_000, 1_000_000_000, 1_000_000_000, 0 }) {
            say("chunk_batch_start", ClientboundChunkBatchStartPacket.INSTANCE, () -> List.of("started 1"));
            say("chunk_batch_finished", new ClientboundChunkBatchFinishedPacket(n), List::of);
        }
        // A fight beginning and ending changes nothing the player holds.
        say("player_combat_enter", ClientboundPlayerCombatEnterPacket.INSTANCE, () -> List.of("combat 1"));
        for (int n : new int[] { 0, 600 }) say("player_combat_end", new ClientboundPlayerCombatEndPacket(n), () -> List.of("combat 0"));
        // How far gone a block someone else is breaking looks; past the ninth stage it is mended.
        for (int[] c : new int[][] { { 501, 3, 64, -7, 0 }, { 501, 3, 64, -7, 9 }, { 501, 3, 64, -7, 10 }, { 77, -30000, -60, 29999, 4 }, { 77, 1, 319, -1, 7 }, { 77, 1, 319, -1, -1 } }) {
            ABOUT.add(c[0]);
            say("block_destruction", new ClientboundBlockDestructionPacket(c[0], new BlockPos(c[1], c[2], c[3]), c[4]), () -> {
                var crack = stage.cracked.get(c[0]);
                return List.of(crack == null ? "whole" : "crack " + crack);
            });
        }

        // Whole chunk columns, as the server first sends them, and what then stands in them.
        var laid = new Block[] { Blocks.STONE, Blocks.OAK_PLANKS, Blocks.GLASS, Blocks.WATER, Blocks.OAK_STAIRS };
        for (int[] column : new int[][] { { 0, 0 }, { -2, 3 }, { 5, -5 } }) {
            var chunk = new net.minecraft.world.level.chunk.LevelChunk(stage, new net.minecraft.world.level.ChunkPos(column[0], column[1]));
            var inColumn = new ArrayList<BlockPos>();
            for (int i = 0; i < 20; i++) {
                var p = new BlockPos(column[0] * 16 + (i * 5) % 16, -64 + i * 19, column[1] * 16 + (i * 7) % 16);
                chunk.setBlockState(p, laid[i % laid.length].defaultBlockState(), false);
                inColumn.add(p);
            }
            inColumn.add(new BlockPos(column[0] * 16 + 8, 200, column[1] * 16 + 8));
            for (var p : inColumn) Collections.addAll(ABOUT, p.getX(), p.getY(), p.getZ());
            say("level_chunk_with_light", new ClientboundLevelChunkWithLightPacket(chunk, stage.getLightEngine(), null, null), () -> {
                var words = new StringBuilder("cells");
                for (var p : inColumn) words.append(' ').append(p.getX()).append(',').append(p.getY()).append(',').append(p.getZ()).append(':').append(Block.getId(stage.getChunk(column[0], column[1]).getBlockState(p)));
                return List.of(words.toString());
            });
        }

        // What is written on a sign, both sides, as the server sends it after the block.
        var signs = new BlockPos[] { new BlockPos(3, 70, 5), new BlockPos(12, -20, 9) };
        String[][] written = { { "hello", "", "a \u00a7cred word", "日本語 ✓" }, { "one", "two", "three", "four" }, { "", "", "", "" } };
        for (int i = 0; i < 6; i++) {
            var at = signs[i % 2];
            if (i < 2) {
                Collections.addAll(ABOUT, at.getX(), at.getY(), at.getZ());
                say("block_update", new ClientboundBlockUpdatePacket(at, Blocks.OAK_SIGN.defaultBlockState()),
                    () -> List.of("cells " + at.getX() + "," + at.getY() + "," + at.getZ() + ":" + Block.getId(stage.getBlockState(at))));
            }
            var tag = new net.minecraft.nbt.CompoundTag();
            for (int side = 0; side < 2; side++) {
                var text = new net.minecraft.nbt.CompoundTag();
                var messages = new net.minecraft.nbt.ListTag();
                for (String line : written[(i + side) % 3]) messages.add(net.minecraft.nbt.StringTag.valueOf(Component.Serializer.toJson(Component.literal(line), access)));
                text.put("messages", messages);
                text.putString("color", new String[] { "black", "red", "light_blue" }[(i + side) % 3]);
                text.putBoolean("has_glowing_text", (i + side) % 2 == 0);
                tag.put(side == 0 ? "front_text" : "back_text", text);
            }
            var buf = new net.minecraft.network.RegistryFriendlyByteBuf(Unpooled.buffer(), (net.minecraft.core.RegistryAccess) access);
            buf.writeBlockPos(at);
            net.minecraft.network.codec.ByteBufCodecs.registry(net.minecraft.core.registries.Registries.BLOCK_ENTITY_TYPE).encode(buf, net.minecraft.world.level.block.entity.BlockEntityType.SIGN);
            buf.writeNbt(tag);
            Collections.addAll(ABOUT, at.getX(), at.getY(), at.getZ());
            say("block_entity_data", ClientboundBlockEntityDataPacket.STREAM_CODEC.decode(buf), () -> {
                var sign = (net.minecraft.world.level.block.entity.SignBlockEntity) stage.getBlockEntity(at);
                var lines = new ArrayList<String>();
                for (boolean front : new boolean[] { true, false }) {
                    var text = sign.getText(front);
                    for (int k = 0; k < 4; k++) lines.add("line " + text.getMessage(k, false).getString());
                    lines.add("dye " + text.getColor().getName());
                    lines.add("glows " + flag(text.hasGlowingText()));
                }
                return lines;
            });
        }

        // What the server offers to finish a command with. Only the answer to the last asking is taken.
        var provider = new net.minecraft.client.multiplayer.ClientSuggestionProvider(Stage.connection, mc);
        Vanilla.set(Stage.connection, ClientPacketListener.class, "suggestionsProvider", provider);
        var providing = net.minecraft.client.multiplayer.ClientSuggestionProvider.class;
        for (Object[] offer : new Object[][] { { 0, 10, 1, new String[] { "spectator", "survival" } }, { 0, 1, 3, new String[] { "give" } }, { 0, 6, 0, new String[] {} }, { 0, 0, 0, new String[] { "日本語 ✓", "a b" } }, { 1, 3, 2, new String[] { "late" } } }) {
            var taken = new java.util.concurrent.CompletableFuture<com.mojang.brigadier.suggestion.Suggestions>();
            Vanilla.set(provider, providing, "pendingSuggestionsFuture", taken);
            int asking = ++suggested;
            Vanilla.set(provider, providing, "pendingSuggestionsId", asking);
            var words = new ArrayList<net.minecraft.network.protocol.game.ClientboundCommandSuggestionsPacket.Entry>();
            for (String w : (String[]) offer[3]) words.add(new net.minecraft.network.protocol.game.ClientboundCommandSuggestionsPacket.Entry(w, words.isEmpty() ? Optional.of(Component.literal("a note")) : Optional.empty()));
            // The last answers an asking that has been passed by.
            int number = asking - (int) offer[0];
            ABOUT.add(asking);
            say("command_suggestions", new ClientboundCommandSuggestionsPacket(number, (int) offer[1], (int) offer[2], words), () -> {
                var lines = new ArrayList<String>();
                var got = taken.getNow(null);
                if (got == null) return List.of("nothing taken");
                for (var one : got.getList()) lines.add("offer " + one.getRange().getStart() + " " + one.getRange().getLength() + " " + one.getText());
                return lines.isEmpty() ? List.of("nothing taken") : lines;
            });
        }

        // Who sits on what, whose eyes are looked through, and being sent away.
        me.setId(99);
        stage.addEntity(me);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "options", Vanilla.blank(net.minecraft.client.Options.class));
        Vanilla.set(mc.options, net.minecraft.client.Options.class, "keyShift", new net.minecraft.client.KeyMapping("key.sneak", 340, "key.categories.movement"));
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "gameRenderer", Vanilla.blank(net.minecraft.client.renderer.GameRenderer.class));
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "narrator", Vanilla.blank(Quiet.class));
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "cameraEntity", me);
        for (int id : new int[] { 900, 901, 902, 903 }) {
            var kind = id == 902 ? net.minecraft.world.entity.EntityType.HORSE : id == 903 ? net.minecraft.world.entity.EntityType.CHEST_BOAT : net.minecraft.world.entity.EntityType.PIG;
            ABOUT.add(id);
            say("add_entity", new ClientboundAddEntityPacket(id, new UUID(1, id), id - 898.5, 70, 4.5, 0, 0, kind, 0, net.minecraft.world.phys.Vec3.ZERO, 0),
                () -> { var e = stage.getEntity(id); return List.of("present 1", "type " + BuiltInRegistries.ENTITY_TYPE.getId(e.getType()), "at " + part(e.getX()) + " " + part(e.getY()) + " " + part(e.getZ()), "yaw 0", "pitch 0"); });
        }
        for (int[] c : new int[][] { { 900, 99 }, { 900 }, { 901, 900, 99 }, { 901, 99 }, { 900, 99 }, { 900, 901 }, { 4040, 99 }, { 900 }, { 902, 99 }, { 902 }, { 903, 99 }, { 903 } }) {
            var buf = new net.minecraft.network.FriendlyByteBuf(Unpooled.buffer());
            buf.writeVarInt(c[0]);
            buf.writeVarIntArray(Arrays.copyOfRange(c, 1, c.length));
            ABOUT.add(c[0]);
            say("set_passengers", ClientboundSetPassengersPacket.STREAM_CODEC.decode(buf), () -> {
                var vehicle = stage.getEntity(c[0]);
                return List.of("riding " + (me.getVehicle() == null ? 0 : me.getVehicle().getId()), "ridden " + flag(vehicle != null && !vehicle.getPassengers().isEmpty()), "opens " + flag(mode.isServerControlledInventory()));
            });
        }
        for (int id : new int[] { 900, 901, 99, 4040 }) {
            var buf = new net.minecraft.network.FriendlyByteBuf(Unpooled.buffer());
            buf.writeVarInt(id);
            say("set_camera", ClientboundSetCameraPacket.STREAM_CODEC.decode(buf), () -> List.of("watches " + (mc.getCameraEntity() == me ? 0 : mc.getCameraEntity().getId())));
        }
        for (String why : new String[] { "", "Kicked", "Server closed", "日本語 ✓" })
            say("disconnect", new net.minecraft.network.protocol.common.ClientboundDisconnectPacket(Component.literal(why)), () -> List.of("reason " + disconnected));

        // Being sent away before play.
        for (String why : new String[] { "Kicked", "You are not whitelisted", "日本語 ✓" }) {
            keeps = () -> List.of("reason " + disconnected);
            configuring("disconnect", new net.minecraft.network.protocol.common.ClientboundDisconnectPacket(Component.literal(why)), p -> p.handle(configuration));
        }
        keeps = List::of;

        // Extended Configuration S2C packets.
        var srvData = new net.minecraft.client.multiplayer.ServerData("Test", "127.0.0.1", net.minecraft.client.multiplayer.ServerData.Type.OTHER);
        srvData.setResourcePackStatus(net.minecraft.client.multiplayer.ServerData.ServerPackStatus.DISABLED);
        var packIds = new ArrayList<UUID>();
        var packSrc = new net.minecraft.client.resources.server.DownloadedPackSource(mc, Files.createTempDirectory("packs"), new net.minecraft.client.main.GameConfig.UserData(null, null, null, null)) {
            @Override public void pushPack(UUID id, java.net.URL url, String hash) {
                packIds.add(id);
                replied.add(new net.minecraft.network.protocol.common.ServerboundResourcePackPacket(id, net.minecraft.network.protocol.common.ServerboundResourcePackPacket.Action.DECLINED));
            }
            @Override public void popPack(UUID id) { packIds.remove(id); }
            @Override public void popAll() { packIds.clear(); }
        };
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "downloadedPackSource", packSrc);
        Vanilla.set(configuration, net.minecraft.client.multiplayer.ClientCommonPacketListenerImpl.class, "serverData", srvData);
        Vanilla.set(configuration, net.minecraft.client.multiplayer.ClientCommonPacketListenerImpl.class, "telemetryManager", telemetry);
        Vanilla.set(Stage.connection, net.minecraft.client.multiplayer.ClientCommonPacketListenerImpl.class, "serverData", srvData);
        for (String brand : new String[] { "vanilla", "hyper-mc" }) {
            keeps = () -> {
                try { return List.of("brand " + Vanilla.get(configuration, net.minecraft.client.multiplayer.ClientCommonPacketListenerImpl.class, "serverBrand")); }
                catch (Exception e) { throw new RuntimeException(e); }
            };
            configuring("custom_payload", new net.minecraft.network.protocol.common.ClientboundCustomPayloadPacket(new net.minecraft.network.protocol.common.custom.BrandPayload(brand)), p -> p.handle(configuration));
        }
        {
            var details = new LinkedHashMap<String, String>();
            details.put("engine", "hyper");
            details.put("mode", "headless");
            keeps = () -> {
                try {
                    @SuppressWarnings("unchecked") var got = (Map<String, String>) Vanilla.get(configuration, net.minecraft.client.multiplayer.ClientCommonPacketListenerImpl.class, "customReportDetails");
                    var ls = new ArrayList<String>();
                    got.entrySet().stream().sorted(Map.Entry.comparingByKey()).forEach(e -> ls.add("detail " + e.getKey() + "=" + e.getValue()));
                    return ls;
                } catch (Exception e) { throw new RuntimeException(e); }
            };
            configuring("custom_report_details", new net.minecraft.network.protocol.common.ClientboundCustomReportDetailsPacket(details), p -> p.handle(configuration));
        }
        {
            var links = List.of(new net.minecraft.server.ServerLinks.UntrustedEntry(com.mojang.datafixers.util.Either.left(net.minecraft.server.ServerLinks.KnownLinkType.BUG_REPORT), "https://example.invalid/bug"));
            keeps = () -> {
                try {
                    var got = (net.minecraft.server.ServerLinks) Vanilla.get(configuration, net.minecraft.client.multiplayer.ClientCommonPacketListenerImpl.class, "serverLinks");
                    var ls = new ArrayList<String>();
                    for (var e : got.entries()) ls.add("link " + e.link());
                    return ls;
                } catch (Exception e) { throw new RuntimeException(e); }
            };
            configuring("server_links", new net.minecraft.network.protocol.common.ClientboundServerLinksPacket(links), p -> p.handle(configuration));
        }
        {
            var packUuid = new UUID(0x0102030405060708L, 0x1112131415161718L);
            keeps = () -> List.of("packs " + packIds.size());
            configuring("resource_pack_push", new net.minecraft.network.protocol.common.ClientboundResourcePackPushPacket(packUuid, "https://example.invalid/pack.zip", "0123456789abcdef", false, Optional.empty()), p -> p.handle(configuration));
            configuring("resource_pack_pop", new net.minecraft.network.protocol.common.ClientboundResourcePackPopPacket(Optional.empty()), p -> p.handle(configuration));
        }
        {
            keeps = () -> List.of("chat 0");
            configuring("reset_chat", net.minecraft.network.protocol.configuration.ClientboundResetChatPacket.INSTANCE, p -> {});
        }
        {
            var feats = Set.of(net.minecraft.resources.ResourceLocation.withDefaultNamespace("vanilla"));
            keeps = () -> List.of("features minecraft:vanilla");
            configuring("update_enabled_features", new net.minecraft.network.protocol.configuration.ClientboundUpdateEnabledFeaturesPacket(feats), p -> p.handle(configuration));
        }
        Vanilla.set(Stage.connection, ClientPacketListener.class, "searchTrees", new net.minecraft.client.multiplayer.SessionSearchTrees());
        {
            var tb = new net.minecraft.network.FriendlyByteBuf(Unpooled.buffer());
            tb.writeVarInt(1); tb.writeResourceLocation(net.minecraft.resources.ResourceLocation.withDefaultNamespace("mineable/pickaxe")); tb.writeIntIdList(it.unimi.dsi.fastutil.ints.IntList.of(1, 2, 3));
            var tagPayload = net.minecraft.tags.TagNetworkSerialization.NetworkPayload.read(tb);
            var tagMap = Map.<net.minecraft.resources.ResourceKey<? extends net.minecraft.core.Registry<?>>, net.minecraft.tags.TagNetworkSerialization.NetworkPayload>of(net.minecraft.core.registries.Registries.BLOCK, tagPayload);
            keeps = () -> List.of("tags 1");
            configuring("update_tags", new net.minecraft.network.protocol.common.ClientboundUpdateTagsPacket(tagMap), p -> {});
        }
        keeps = List::of;

        // Extended Play S2C packets.
        for (String brand : new String[] { "vanilla", "hyper-mc" }) {
            say("custom_payload", new net.minecraft.network.protocol.common.ClientboundCustomPayloadPacket(new net.minecraft.network.protocol.common.custom.BrandPayload(brand)), () -> {
                try { return List.of("brand " + Vanilla.get(Stage.connection, net.minecraft.client.multiplayer.ClientCommonPacketListenerImpl.class, "serverBrand")); }
                catch (Exception e) { throw new RuntimeException(e); }
            });
        }
        {
            var details = new LinkedHashMap<String, String>();
            details.put("engine", "hyper");
            details.put("mode", "play");
            say("custom_report_details", new net.minecraft.network.protocol.common.ClientboundCustomReportDetailsPacket(details), () -> {
                try {
                    @SuppressWarnings("unchecked") var got = (Map<String, String>) Vanilla.get(Stage.connection, net.minecraft.client.multiplayer.ClientCommonPacketListenerImpl.class, "customReportDetails");
                    var ls = new ArrayList<String>();
                    got.entrySet().stream().sorted(Map.Entry.comparingByKey()).forEach(e -> ls.add("detail " + e.getKey() + "=" + e.getValue()));
                    return ls;
                } catch (Exception e) { throw new RuntimeException(e); }
            });
        }
        {
            var links = List.of(new net.minecraft.server.ServerLinks.UntrustedEntry(com.mojang.datafixers.util.Either.left(net.minecraft.server.ServerLinks.KnownLinkType.BUG_REPORT), "https://example.invalid/play-bug"));
            say("server_links", new net.minecraft.network.protocol.common.ClientboundServerLinksPacket(links), () -> {
                try {
                    var got = (net.minecraft.server.ServerLinks) Vanilla.get(Stage.connection, net.minecraft.client.multiplayer.ClientCommonPacketListenerImpl.class, "serverLinks");
                    var ls = new ArrayList<String>();
                    for (var e : got.entries()) ls.add("link " + e.link());
                    return ls;
                } catch (Exception e) { throw new RuntimeException(e); }
            });
        }
        for (int delay : new int[] { 0, 15, 30 }) {
            border.setWarningTime(delay);
            say("set_border_warning_delay", new ClientboundSetBorderWarningDelayPacket(border), () -> List.of("delay " + stage.getWorldBorder().getWarningTime()));
        }
        for (int dist : new int[] { 0, 5, 16 }) {
            border.setWarningBlocks(dist);
            say("set_border_warning_distance", new ClientboundSetBorderWarningDistancePacket(border), () -> List.of("distance " + stage.getWorldBorder().getWarningBlocks()));
        }
        for (Object[] ts : new Object[][] { { 20.0f, false }, { 10.0f, true }, { 40.0f, false } })
            say("ticking_state", new ClientboundTickingStatePacket((float) ts[0], (boolean) ts[1]), () -> List.of("rate " + part(stage.tickRateManager().tickrate()), "frozen " + flag(stage.tickRateManager().isFrozen())));
        for (int steps : new int[] { 0, 5, 20 })
            say("ticking_step", new ClientboundTickingStepPacket(steps), () -> List.of("steps " + stage.tickRateManager().frozenTicksToRun()));
        {
            var root = new com.mojang.brigadier.tree.RootCommandNode<net.minecraft.commands.SharedSuggestionProvider>();
            root.addChild(com.mojang.brigadier.builder.LiteralArgumentBuilder.<net.minecraft.commands.SharedSuggestionProvider>literal("help").build());
            root.addChild(com.mojang.brigadier.builder.LiteralArgumentBuilder.<net.minecraft.commands.SharedSuggestionProvider>literal("say").build());
            say("commands", new ClientboundCommandsPacket(root), () -> {
                var cmds = new ArrayList<String>();
                for (var n : Stage.connection.getCommands().getRoot().getChildren()) cmds.add("cmd " + n.getName());
                Collections.sort(cmds);
                return cmds;
            });
        }
        for (var act : new Object[][] {
            { ClientboundCustomChatCompletionsPacket.Action.SET, List.of("alpha", "beta") },
            { ClientboundCustomChatCompletionsPacket.Action.ADD, List.of("gamma") },
            { ClientboundCustomChatCompletionsPacket.Action.REMOVE, List.of("beta") },
        }) {
            @SuppressWarnings("unchecked") var entries = (List<String>) act[1];
            say("custom_chat_completions", new ClientboundCustomChatCompletionsPacket((ClientboundCustomChatCompletionsPacket.Action) act[0], entries), () -> {
                var ls = new ArrayList<String>();
                for (var s : Stage.connection.getSuggestionsProvider().getCustomTabSugggestions()) ls.add("comp " + s);
                Collections.sort(ls);
                return ls;
            });
        }
        {
            var packUuid = new UUID(0x2122232425262728L, 0x3132333435363738L);
            say("resource_pack_push", new net.minecraft.network.protocol.common.ClientboundResourcePackPushPacket(packUuid, "https://example.invalid/play-pack.zip", "fedcba9876543210", false, Optional.empty()), () -> List.of("packs " + packIds.size()));
            say("resource_pack_pop", new net.minecraft.network.protocol.common.ClientboundResourcePackPopPacket(Optional.empty()), () -> List.of("packs " + packIds.size()));
        }
        {
            var fireball = new net.minecraft.world.entity.projectile.SmallFireball(net.minecraft.world.entity.EntityType.SMALL_FIREBALL, stage);
            fireball.setId(910);
            stage.addEntity(fireball);
            for (double pwr : new double[] { 0.1, 0.25, 1.5 }) {
                ABOUT.add(910);
                say("projectile_power", new ClientboundProjectilePowerPacket(910, pwr), () -> List.of("power " + part(((net.minecraft.world.entity.projectile.AbstractHurtingProjectile) stage.getEntity(910)).accelerationPower)));
            }
        }
        var bundleDelim = play.codec().decode(Unpooled.wrappedBuffer(new byte[] { 0 }));
        say("bundle_delimiter", bundleDelim, () -> List.of("bundle 1"));
        say("bundle_delimiter", bundleDelim, () -> List.of("bundle 0"));
        Vanilla.set(Stage.connection, ClientPacketListener.class, "debugQueryHandler", new net.minecraft.client.DebugQueryHandler(Stage.connection));
        Vanilla.set(Stage.connection, ClientPacketListener.class, "advancements", new net.minecraft.client.multiplayer.ClientAdvancements(mc, telemetry));
        Vanilla.set(Stage.connection, ClientPacketListener.class, "pingDebugMonitor", new net.minecraft.client.multiplayer.PingDebugMonitor(Stage.connection, new net.minecraft.util.debugchart.LocalSampleLogger(1)));
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "chatListener", new net.minecraft.client.multiplayer.chat.ChatListener(mc));
        var chatComp = Vanilla.blank(net.minecraft.client.gui.components.ChatComponent.class);
        Vanilla.set(chatComp, net.minecraft.client.gui.components.ChatComponent.class, "minecraft", mc);
        Vanilla.set(chatComp, net.minecraft.client.gui.components.ChatComponent.class, "allMessages", new ArrayList<>());
        Vanilla.set(chatComp, net.minecraft.client.gui.components.ChatComponent.class, "trimmedMessages", new ArrayList<>());
        Vanilla.set(chatComp, net.minecraft.client.gui.components.ChatComponent.class, "messageDeletionQueue", new ArrayList<>());
        Vanilla.set(gui, Gui.class, "chat", chatComp);
        for (int tx : new int[] { 7, 42 }) {
            say("tag_query", new ClientboundTagQueryPacket(tx, new net.minecraft.nbt.CompoundTag()), () -> List.of("query " + tx));
        }
        for (long stamp : new long[] { 0, 987654321L })
            say("pong_response", new net.minecraft.network.protocol.ping.ClientboundPongResponsePacket(stamp), () -> List.of("pinged 1"));
        say("select_advancements_tab", new ClientboundSelectAdvancementsTabPacket(net.minecraft.resources.ResourceLocation.withDefaultNamespace("story/root")), () -> List.of("tab minecraft:story/root"));
        say("select_advancements_tab", new ClientboundSelectAdvancementsTabPacket(null), () -> List.of("tab "));
        say("server_data", new ClientboundServerDataPacket(Component.literal("Hello Hyper"), Optional.empty()), () -> List.of("motd " + srvData.motd.getString()));
        var dbg = Vanilla.blank(net.minecraft.client.gui.components.DebugScreenOverlay.class);
        Vanilla.set(dbg, net.minecraft.client.gui.components.DebugScreenOverlay.class, "remoteSupportingLoggers", Map.of(net.minecraft.util.debugchart.RemoteDebugSampleType.TICK_TIME, new net.minecraft.util.debugchart.LocalSampleLogger(240)));
        Vanilla.set(gui, Gui.class, "debugOverlay", dbg);
        say("debug_sample", new ClientboundDebugSamplePacket(new long[] { 10, 20, 30 }, net.minecraft.util.debugchart.RemoteDebugSampleType.TICK_TIME), () -> List.of("samples 3 0"));
        Vanilla.set(Stage.connection, ClientPacketListener.class, "messageSignatureCache", net.minecraft.network.chat.MessageSignatureCache.createDefault());
        Vanilla.set(Stage.connection, ClientPacketListener.class, "lastSeenMessages", new net.minecraft.network.chat.LastSeenMessagesTracker(20));
        say("delete_chat", new ClientboundDeleteChatPacket(new net.minecraft.network.chat.MessageSignature.Packed(new net.minecraft.network.chat.MessageSignature(new byte[256]))), () -> List.of("deleted 1"));
        Vanilla.set(Stage.connection, ClientPacketListener.class, "searchTrees", new net.minecraft.client.multiplayer.SessionSearchTrees());
        {
            var tb = new net.minecraft.network.FriendlyByteBuf(Unpooled.buffer());
            tb.writeVarInt(1); tb.writeResourceLocation(net.minecraft.resources.ResourceLocation.withDefaultNamespace("logs")); tb.writeIntIdList(it.unimi.dsi.fastutil.ints.IntList.of(10, 11));
            var tagPayload = net.minecraft.tags.TagNetworkSerialization.NetworkPayload.read(tb);
            var tagMap = Map.<net.minecraft.resources.ResourceKey<? extends net.minecraft.core.Registry<?>>, net.minecraft.tags.TagNetworkSerialization.NetworkPayload>of(net.minecraft.core.registries.Registries.BLOCK, tagPayload);
            say("update_tags", new net.minecraft.network.protocol.common.ClientboundUpdateTagsPacket(tagMap), () -> List.of("tags 1"));
        }
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "mouseHandler", Vanilla.blank(net.minecraft.client.MouseHandler.class));
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "window", Vanilla.blank(com.mojang.blaze3d.platform.Window.class));
        say("container_close", new ClientboundContainerClosePacket(0), () -> List.of("open 0"));
        for (var hand : net.minecraft.world.InteractionHand.values())
            say("open_book", new ClientboundOpenBookPacket(hand), () -> List.of("hand " + hand.ordinal()));

        // Remaining play & configuration packets handled by the client.
        say("block_changed_ack", new ClientboundBlockChangedAckPacket(42), () -> List.of("ack 1"));
        say("chunks_biomes", new ClientboundChunksBiomesPacket(List.of()), () -> List.of("biomes 1"));
        {
            Vanilla.set(gui, Gui.class, "chat", Vanilla.blank(QuietChat.class));
            Vanilla.set(mc, net.minecraft.client.Minecraft.class, "options", new net.minecraft.client.Options(mc, new File("/nonexistent")));
            Vanilla.set(mc, net.minecraft.client.Minecraft.class, "reportingContext", net.minecraft.client.multiplayer.chat.report.ReportingContext.create(net.minecraft.client.multiplayer.chat.report.ReportEnvironment.local(), com.mojang.authlib.minecraft.UserApiService.OFFLINE));
            var bound = new net.minecraft.network.chat.ChatType.Bound(
                access.registryOrThrow(net.minecraft.core.registries.Registries.CHAT_TYPE).getHolderOrThrow(net.minecraft.network.chat.ChatType.CHAT),
                Component.literal("Alex"), Optional.empty());
            say("disguised_chat", new ClientboundDisguisedChatPacket(Component.literal("Hello disguised"), bound), () -> List.of("chat 1"));
            var pchat = new ClientboundPlayerChatPacket(
                new UUID(1, 2), 0, null,
                new net.minecraft.network.chat.SignedMessageBody.Packed("Hello player", java.time.Instant.EPOCH, 0L, new net.minecraft.network.chat.LastSeenMessages.Packed(List.of())),
                Component.literal("Hello player"), net.minecraft.network.chat.FilterMask.PASS_THROUGH, bound);
            say("player_chat", pchat, () -> List.of("chat 1"));
        }
        {
            var boat = new net.minecraft.world.entity.vehicle.Boat(stage, 12.5, 64.0, -7.5);
            boat.setYRot(90f); boat.setXRot(15f);
            say("move_vehicle", new ClientboundMoveVehiclePacket(boat), () -> List.of("at 1250 6400 -750", "yaw 9000", "pitch 1500"));
        }
        {
            var light = new ClientboundLightUpdatePacket(new net.minecraft.world.level.ChunkPos(0, 0), stage.getLightEngine(), new BitSet(), new BitSet());
            say("light_update", light, () -> List.of("light 1"));
        }
        Vanilla.set(Stage.connection, ClientPacketListener.class, "recipeManager", new net.minecraft.world.item.crafting.RecipeManager(access));
        Vanilla.set(Stage.connection, ClientPacketListener.class, "advancements", new net.minecraft.client.multiplayer.ClientAdvancements(mc, telemetry));
        say("update_recipes", new ClientboundUpdateRecipesPacket(List.of()), () -> List.of("recipes 0"));
        say("recipe", new ClientboundRecipePacket(ClientboundRecipePacket.State.INIT, List.of(), List.of(), new net.minecraft.stats.RecipeBookSettings()), () -> List.of("recipe_book 1"));
        say("place_ghost_recipe", new ClientboundPlaceGhostRecipePacket(0, new net.minecraft.world.item.crafting.RecipeHolder<>(net.minecraft.resources.ResourceLocation.withDefaultNamespace("oak_planks"), null)), () -> List.of("ghost 1"));
        say("update_advancements", new ClientboundUpdateAdvancementsPacket(true, List.of(), Set.of(), Map.of()), () -> List.of("advancements 1"));
        {
            var mobA = new net.minecraft.world.entity.animal.Pig(net.minecraft.world.entity.EntityType.PIG, stage);
            mobA.setId(901);
            say("set_entity_link", new ClientboundSetEntityLinkPacket(mobA, null), () -> List.of("link 1"));
        }
        {
            var dimType = access.registryOrThrow(net.minecraft.core.registries.Registries.DIMENSION_TYPE).getHolderOrThrow(net.minecraft.world.level.dimension.BuiltinDimensionTypes.OVERWORLD);
            var info = new CommonPlayerSpawnInfo(dimType, net.minecraft.world.level.Level.OVERWORLD, 12345L, net.minecraft.world.level.GameType.CREATIVE, net.minecraft.world.level.GameType.SURVIVAL, false, false, Optional.empty(), 0);
            var pkt = new ClientboundRespawnPacket(info, (byte) 0);
            var buf = Unpooled.buffer();
            play.codec().encode(buf, pkt);
            var bytes = new byte[buf.readableBytes()];
            buf.readBytes(bytes);
            asked.writeUTF("respawn"); asked.writeShort(bytes.length); asked.write(bytes); asked.writeByte(0);
            said.writeUTF("handles play/respawn"); said.writeByte(2); said.writeUTF("respawn 1"); said.writeUTF("mode 1");
            cases++;
        }
        {
            var xfer = new net.minecraft.network.protocol.common.ClientboundTransferPacket("play.example.com", 25565);
            keeps = () -> List.of("transfer play.example.com 25565");
            configuring("transfer", xfer, p -> {});
            var buf = Unpooled.buffer();
            play.codec().encode(buf, xfer);
            var bytes = new byte[buf.readableBytes()];
            buf.readBytes(bytes);
            asked.writeUTF("transfer"); asked.writeShort(bytes.length); asked.write(bytes); asked.writeByte(0);
            said.writeUTF("handles play/transfer"); said.writeByte(1); said.writeUTF("transfer play.example.com 25565");
            cases++;
        }

        // What a server says of itself to the list, and its ping coming back.
        for (var one : new Object[][] { { "A Server", 3, 20 }, { "", 0, 0 }, { "日本語 ✓ two\nlines", 127, 100000 } }) {
            var says = new net.minecraft.network.protocol.status.ServerStatus(Component.literal((String) one[0]).append(one[0].equals("") ? "" : " and more"),
                Optional.of(new net.minecraft.network.protocol.status.ServerStatus.Players((int) one[2], (int) one[1], List.of())),
                Optional.of(new net.minecraft.network.protocol.status.ServerStatus.Version("1.21.1", 767)), Optional.empty(), false);
            looked("status_response", new net.minecraft.network.protocol.status.ClientboundStatusResponsePacket(says),
                List.of("motd " + says.description().getString(), "online " + says.players().orElseThrow().online(), "max " + says.players().orElseThrow().max(), "version " + says.version().orElseThrow().name(), "protocol " + says.version().orElseThrow().protocol()));
        }
        for (long stamp : new long[] { 0, 123456789L }) looked("pong_response", new net.minecraft.network.protocol.ping.ClientboundPongResponsePacket(stamp), List.of("pinged 1"));

        String out = args[0];
        write(out + "/handles.asked.gz", askedBytes);
        write(out + "/handles.said.gz", saidBytes);
        System.out.println(cases + " packets");
        Runtime.getRuntime().halt(0);
    }

    static List<String> sidebar(net.minecraft.world.scores.Scoreboard board) {
        var shown = board.getDisplayObjective(net.minecraft.world.scores.DisplaySlot.SIDEBAR);
        if (shown == null) return List.of("title ");
        var lines = new ArrayList<String>();
        lines.add("title " + shown.getDisplayName().getString());
        var format = shown.numberFormatOrDefault(net.minecraft.network.chat.numbers.StyledFormat.SIDEBAR_DEFAULT);
        board.listPlayerScores(shown).stream().filter(e -> !e.isHidden())
            .sorted(Comparator.comparing(net.minecraft.world.scores.PlayerScoreEntry::value).reversed().thenComparing(net.minecraft.world.scores.PlayerScoreEntry::owner, String.CASE_INSENSITIVE_ORDER))
            .limit(15)
            .forEach(e -> lines.add("row " + net.minecraft.world.scores.PlayerTeam.formatNameForTeam(board.getPlayersTeam(e.owner()), e.ownerName()).getString() + "=" + e.formatValue(format).getString()));
        return lines;
    }

    static float headTo(net.minecraft.world.entity.LivingEntity e) {
        try {
            var steps = net.minecraft.world.entity.LivingEntity.class.getDeclaredField("lerpHeadSteps"); steps.setAccessible(true);
            if (steps.getInt(e) == 0) return e.getYHeadRot();
            var to = net.minecraft.world.entity.LivingEntity.class.getDeclaredField("lerpYHeadRot"); to.setAccessible(true);
            return (float) to.getDouble(e);
        } catch (Exception x) { throw new RuntimeException(x); }
    }

    static ClientboundPlayerInfoUpdatePacket playerInfo(EnumSet<ClientboundPlayerInfoUpdatePacket.Action> actions, ClientboundPlayerInfoUpdatePacket.Entry entry) {
        var packet = new ClientboundPlayerInfoUpdatePacket(actions, List.<net.minecraft.server.level.ServerPlayer>of());
        try { Vanilla.set(packet, ClientboundPlayerInfoUpdatePacket.class, "entries", List.of(entry)); } catch (Exception e) { throw new RuntimeException(e); }
        return packet;
    }

    @SuppressWarnings("unchecked")
    static <T> int statId(net.minecraft.stats.Stat<T> stat) { return stat.getType().getRegistry().getId(stat.getValue()); }

    /** Which sounds the client is told to stop. */
    static final class Ears extends net.minecraft.client.sounds.SoundManager {
        String stopped = "";
        Ears() { super(null); }
        @Override public void stop(net.minecraft.resources.ResourceLocation name, net.minecraft.sounds.SoundSource source) {
            stopped = "stop " + (name == null ? "" : name.getPath()) + " " + (source == null ? -1 : source.ordinal());
        }
    }

    static Object centre(Object of, String name) throws Exception { var f = of.getClass().getDeclaredField(name); f.setAccessible(true); return f.get(of); }
    /** What the next packet is about, for the client's values to be read by. */
    static final List<Integer> ABOUT = new ArrayList<>();
    static String part(double v) { return Long.toString(Math.round(v * 100)); }
    static String flag(boolean b) { return b ? "1" : "0"; }
    static Object field(String name) {
        try { var f = Gui.class.getDeclaredField(name); f.setAccessible(true); return f.get(gui); } catch (Exception e) { throw new RuntimeException(e); }
    }
    static String words(String name) { var c = (Component) field(name); return c == null ? "" : c.getString(); }
    static String tabbed(Object tab, String name) {
        try { var c = (Component) Vanilla.get(tab, tab.getClass(), name); return c == null ? "" : c.getString(); } catch (Exception e) { throw new RuntimeException(e); }
    }
    static String slots() {
        var out = new StringBuilder();
        for (var slot : me.inventoryMenu.slots) {
            var s = slot.getItem();
            if (!s.isEmpty()) out.append(slot.index).append(':').append(BuiltInRegistries.ITEM.getId(s.getItem())).append('x').append(s.getCount()).append(' ');
        }
        return out.toString().trim();
    }

    static void say(String name, Packet<? super ClientGamePacketListener> packet, Supplier<List<String>> read) throws IOException {
        var buf = Unpooled.buffer();
        play.codec().encode(buf, packet);
        var bytes = new byte[buf.readableBytes()];
        buf.readBytes(bytes);
        replied.clear();
        if (!(packet instanceof net.minecraft.network.protocol.BundleDelimiterPacket)) packet.handle(Stage.connection);
        var lines = new ArrayList<>(read.get());
        for (var reply : replied) {
            var out = Unpooled.buffer();
            @SuppressWarnings("unchecked") var one = (Packet<? super net.minecraft.network.protocol.game.ServerGamePacketListener>) reply;
            answers.codec().encode(out, one);
            var said2 = new byte[out.readableBytes()];
            out.readBytes(said2);
            lines.add("reply " + HexFormat.of().formatHex(said2));
        }
        asked.writeUTF(name);
        asked.writeShort(bytes.length);
        asked.write(bytes);
        asked.writeByte(ABOUT.size());
        for (int n : ABOUT) asked.writeInt(n);
        ABOUT.clear();
        said.writeUTF("handles play/" + name);
        said.writeByte(lines.size());
        for (String line : lines) said.writeUTF(line);
        cases++;
    }

    static <L extends net.minecraft.network.PacketListener, P extends Packet<? super L>> void configuring(String name, P packet, java.util.function.Consumer<P> handle) throws IOException {
        @SuppressWarnings("unchecked") var in = (ProtocolInfo<net.minecraft.network.protocol.configuration.ClientConfigurationPacketListener>) (ProtocolInfo<?>) net.minecraft.network.protocol.configuration.ConfigurationProtocols.CLIENTBOUND;
        var buf = Unpooled.buffer();
        @SuppressWarnings("unchecked") var told = (Packet<? super net.minecraft.network.protocol.configuration.ClientConfigurationPacketListener>) (Packet<?>) packet;
        in.codec().encode(buf, told);
        var bytes = new byte[buf.readableBytes()];
        buf.readBytes(bytes);
        replied.clear();
        handle.accept(packet);
        var lines = new ArrayList<String>(keeps.get());
        for (var reply : replied) {
            var back = Unpooled.buffer();
            @SuppressWarnings("unchecked") var one = (Packet<? super net.minecraft.network.protocol.configuration.ServerConfigurationPacketListener>) reply;
            net.minecraft.network.protocol.configuration.ConfigurationProtocols.SERVERBOUND.codec().encode(back, one);
            var answer = new byte[back.readableBytes()];
            back.readBytes(answer);
            lines.add("reply " + HexFormat.of().formatHex(answer));
        }
        asked.writeUTF("configuration/" + name);
        asked.writeShort(bytes.length);
        asked.write(bytes);
        asked.writeByte(0);
        said.writeUTF("handles configuration/" + name);
        said.writeByte(lines.size());
        for (String line : lines) said.writeUTF(line);
        cases++;
    }

    /** One packet of the status protocol: its bytes, and what vanilla's own class holds of it. */
    @SuppressWarnings("unchecked")
    static void looked(String name, Packet<?> packet, List<String> lines) throws IOException {
        var buf = Unpooled.buffer();
        ((net.minecraft.network.codec.StreamCodec<io.netty.buffer.ByteBuf, Packet<?>>) (net.minecraft.network.codec.StreamCodec<?, ?>) net.minecraft.network.protocol.status.StatusProtocols.CLIENTBOUND.codec()).encode(buf, packet);
        var bytes = new byte[buf.readableBytes()];
        buf.readBytes(bytes);
        asked.writeUTF("status/" + name);
        asked.writeShort(bytes.length);
        asked.write(bytes);
        asked.writeByte(0);
        said.writeUTF("handles status/" + name);
        said.writeByte(lines.size());
        for (String line : lines) said.writeUTF(line);
        cases++;
    }

    static void write(String to, ByteArrayOutputStream body) throws IOException {
        try (var file = new DataOutputStream(new GZIPOutputStream(Files.newOutputStream(Path.of(to))))) { file.writeInt(cases); body.writeTo(file); }
    }
}
