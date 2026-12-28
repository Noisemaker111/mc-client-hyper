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
    static LocalPlayer me;
    static Gui gui;
    static int cases;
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
        Vanilla.set(Stage.connection, ClientPacketListener.class, "telemetryManager", telemetry);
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
        for (int mode2 : new int[] { 1, 2, 3, 0 })
            say("game_event", new ClientboundGameEventPacket(ClientboundGameEventPacket.CHANGE_GAME_MODE, mode2), () -> List.of("mode " + mode.getPlayerMode().getId()));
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

        String out = args[0];
        write(out + "/handles.asked.gz", askedBytes);
        write(out + "/handles.said.gz", saidBytes);
        System.out.println(cases + " packets");
        Runtime.getRuntime().halt(0);
    }

    static Object centre(Object of, String name) throws Exception { var f = of.getClass().getDeclaredField(name); f.setAccessible(true); return f.get(of); }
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
        packet.handle(Stage.connection);
        var lines = read.get();
        asked.writeUTF(name);
        asked.writeShort(bytes.length);
        asked.write(bytes);
        said.writeUTF("handles play/" + name);
        said.writeByte(lines.size());
        for (String line : lines) said.writeUTF(line);
        cases++;
    }

    static void write(String to, ByteArrayOutputStream body) throws IOException {
        try (var file = new DataOutputStream(new GZIPOutputStream(Files.newOutputStream(Path.of(to))))) { file.writeInt(cases); body.writeTo(file); }
    }
}
