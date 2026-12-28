import java.io.*;
import java.net.InetSocketAddress;
import java.util.*;
import java.util.concurrent.CompletableFuture;
import net.minecraft.client.*;
import net.minecraft.client.multiplayer.*;
import net.minecraft.client.player.LocalPlayer;
import net.minecraft.network.Connection;
import net.minecraft.network.protocol.login.ServerboundHelloPacket;
import net.minecraft.util.profiling.InactiveProfiler;

/** Vanilla 1.21.1's own client with no window, joined to a real server and ticked by lines on stdin: the keys pressed
 *  go to its own key mappings, `Minecraft.tick` does the rest, and each tick answers with what the client then holds.
 *    java Drive <host> <port> <name> */
public class Drive {
    static Minecraft mc;

    /** A game whose changes of world draw no frame: everything else it does is Minecraft's own. */
    static final class Seat extends Minecraft {
        Seat() { super(null); }
        @Override public void forceSetScreen(net.minecraft.client.gui.screens.Screen s) { setScreen(s); }
        @Override public void setLevel(ClientLevel to, net.minecraft.client.gui.screens.ReceivingLevelScreen.Reason why) {
            level = to;
            Vanilla.set(levelRenderer, net.minecraft.client.renderer.LevelRenderer.class, "level", to);
            if (particleEngine == null) Vanilla.set(this, Minecraft.class, "particleEngine", new Unlit(to, getTextureManager()));
            else particleEngine.setLevel(to);
        }
    }

    static Minecraft seat() throws Exception {
        Minecraft was = Vanilla.minecraft, now = Vanilla.blank(Seat.class);
        for (var f : Minecraft.class.getDeclaredFields()) {
            if (java.lang.reflect.Modifier.isStatic(f.getModifiers())) continue;
            long at = Vanilla.UNSAFE.objectFieldOffset(f);
            if (!f.getType().isPrimitive()) Vanilla.UNSAFE.putObject(now, at, Vanilla.UNSAFE.getObject(was, at));
        }
        Vanilla.minecraft = now;
        Vanilla.set(null, Minecraft.class, "instance", now);
        Vanilla.set(now.options, Options.class, "minecraft", now);
        return now;
    }

    static void set(String field, Object value) { Vanilla.set(mc, Minecraft.class, field, value); }

    public static void main(String[] args) throws Exception {
        var out = new PrintStream(new FileOutputStream(FileDescriptor.out), true);
        System.setOut(System.err);
        if (args[0].equals("names")) {
            net.minecraft.SharedConstants.tryDetectVersion();
            net.minecraft.server.Bootstrap.bootStrap();
            out.println(names());
            Runtime.getRuntime().halt(0);
        }
        Vanilla.start();
        mc = seat();
        // The whole windowless client the screens are asked of: its fonts, its gui and everything a screen reaches.
        Stage.start();
        EveryScreen.start();
        // The window our client is given, so one cursor position is one place in both.
        var window = mc.getWindow();
        for (String f : new String[] { "width", "framebufferWidth", "guiScaledWidth", "height", "framebufferHeight", "guiScaledHeight" })
            Vanilla.set(window, com.mojang.blaze3d.platform.Window.class, f, f.equals("guiScaledWidth") ? 427 : f.equals("guiScaledHeight") ? 240 : f.endsWith("idth") ? 854 : 480);
        Vanilla.set(null, net.minecraft.Util.class, "timeSource", (net.minecraft.util.TimeSource.NanoTimeSource) System::nanoTime);
        java.net.ProxySelector.setDefault(java.net.ProxySelector.of(null));
        String host = args[0], name = args[2];
        int port = Integer.parseInt(args[1]);
        for (String loud : new String[] { "net.minecraft", "net.minecraft.client", "net.minecraft.network", "net.minecraft.util.thread" }) org.apache.logging.log4j.core.config.Configurator.setLevel(loud, org.apache.logging.log4j.Level.DEBUG);
        furnish(name);
        for (String none : new String[] { "player", "level", "cameraEntity", "gameMode", "screen", "singleplayerServer" }) set(none, null);

        Connection wire = Connection.connectToServer(new InetSocketAddress(host, port), false, null);
        var server = new ServerData("step", host + ":" + port, ServerData.Type.OTHER);
        wire.initiateServerboundPlayConnection(host, port, new ClientHandshakePacketListenerImpl(wire, mc, server, null, false, null, c -> {}, null));
        wire.send(new ServerboundHelloPacket(name, net.minecraft.core.UUIDUtil.createOfflinePlayerUUID(name)));
        set("pendingConnection", wire);

        var in = new BufferedReader(new InputStreamReader(System.in));
        out.println("{\"ready\":true}");
        for (String line; (line = in.readLine()) != null; ) {
            for (String what : line.split(" ")) input(what);
            // What the server sent in one burst is all taken in before the tick, as a game drawing frames between ticks takes it.
            var waiting = (Collection<?>) Vanilla.get(mc, net.minecraft.util.thread.BlockableEventLoop.class, "pendingRunnables");
            boolean joining = mc.player == null;
            do {
                Vanilla.call(net.minecraft.util.thread.BlockableEventLoop.class, mc, "runAllTasks");
                // Making the first world takes this process far longer than a running game, and what came with the login is still on its way.
                Thread.sleep(joining && mc.player != null ? 250 : 10);
                joining = false;
            } while (!waiting.isEmpty());
            // Until there is a player the connecting screen is up, and all it does each tick is this.
            if (mc.player != null) mc.tick();
            else wire.tick();
            out.println(state());
        }
        Runtime.getRuntime().halt(0);
    }

    /** Every packet a client sends, by stage and number: `{"play:26":"move_player_pos",...}`. */
    static String names() {
        var all = new StringJoiner(",", "{", "}");
        for (var stage : List.of(net.minecraft.network.protocol.handshake.HandshakeProtocols.SERVERBOUND_TEMPLATE, net.minecraft.network.protocol.login.LoginProtocols.SERVERBOUND_TEMPLATE,
                net.minecraft.network.protocol.configuration.ConfigurationProtocols.SERVERBOUND_TEMPLATE, net.minecraft.network.protocol.game.GameProtocols.SERVERBOUND_TEMPLATE)) {
            String in = stage.id().id().equals("handshaking") ? "handshake" : stage.id().id();
            stage.listPackets((type, number) -> all.add("\"" + in + ":" + number + "\":\"" + type.id().getPath() + "\""));
        }
        return all.toString();
    }

    /** What `Minecraft`'s constructor would have made, as far as a tick reaches. */
    static void furnish(String name) throws Exception {
        set("gameThread", Thread.currentThread());
        set("pendingRunnables", new java.util.concurrent.ConcurrentLinkedQueue<>());
        set("progressTasks", new java.util.concurrent.ConcurrentLinkedQueue<>());
        set("profiler", InactiveProfiler.INSTANCE);
        set("user", new User(name, net.minecraft.core.UUIDUtil.createOfflinePlayerUUID(name), "0", Optional.empty(), Optional.empty(), User.Type.LEGACY));
        var unseen = Vanilla.blank(Unseen.class);
        Vanilla.set(unseen, net.minecraft.client.renderer.LevelRenderer.class, "minecraft", mc);
        Vanilla.set(unseen, net.minecraft.client.renderer.LevelRenderer.class, "destroyingBlocks", new it.unimi.dsi.fastutil.ints.Int2ObjectOpenHashMap<>());
        Vanilla.set(unseen, net.minecraft.client.renderer.LevelRenderer.class, "destructionProgress", new it.unimi.dsi.fastutil.longs.Long2ObjectOpenHashMap<>());
        Vanilla.set(unseen, net.minecraft.client.renderer.LevelRenderer.class, "playingJukeboxSongs", new HashMap<>());
        set("levelRenderer", unseen);
        set("keyboardHandler", new KeyboardHandler(mc));
        Vanilla.set(mc.gameRenderer, net.minecraft.client.renderer.GameRenderer.class, "itemInHandRenderer", new net.minecraft.client.renderer.ItemInHandRenderer(mc, mc.getEntityRenderDispatcher(), mc.getItemRenderer()));
        Vanilla.set(mc.gameRenderer, net.minecraft.client.renderer.GameRenderer.class, "lightTexture", Vanilla.blank(NoLight.class));
        Vanilla.set(mc.gameRenderer, net.minecraft.client.renderer.GameRenderer.class, "mainCamera", new Camera());
        Vanilla.set(mc.gameRenderer, net.minecraft.client.renderer.GameRenderer.class, "random", net.minecraft.util.RandomSource.create(0));
        set("quickPlayLog", net.minecraft.client.quickplay.QuickPlayLog.of(null));
        set("debugRenderer", new net.minecraft.client.renderer.debug.DebugRenderer(mc));
        set("particleEngine", null);
        set("soundManager", Vanilla.blank(Heard.class));
        set("noRender", true);
        set("timer", new DeltaTracker.Timer(20.0f, 0L, f -> f));
        set("metricsRecorder", net.minecraft.util.profiling.metrics.profiling.InactiveMetricsRecorder.INSTANCE);
        set("chatListener", new net.minecraft.client.multiplayer.chat.ChatListener(mc));
        var narrator = Vanilla.blank(net.minecraft.client.GameNarrator.class);
        Vanilla.set(narrator, net.minecraft.client.GameNarrator.class, "minecraft", mc);
        Vanilla.set(narrator, net.minecraft.client.GameNarrator.class, "narrator", com.mojang.text2speech.Narrator.EMPTY);
        set("narrator", narrator);
        set("gui", new net.minecraft.client.gui.Gui(mc));
        set("tutorial", new net.minecraft.client.tutorial.Tutorial(mc, mc.options));
        Vanilla.set(mc.gameRenderer, net.minecraft.client.renderer.GameRenderer.class, "minecraft", mc);
        Vanilla.set(mc.mouseHandler, MouseHandler.class, "minecraft", mc);
        Vanilla.set(mc.mouseHandler, MouseHandler.class, "mouseGrabbed", true);
    }

    /** Keeps the name of every sound asked for since the last tick, and plays none. */
    static final class Heard extends net.minecraft.client.sounds.SoundManager {
        static final List<String> SINCE = new ArrayList<>();
        Heard() { super(null); }
        @Override public void play(net.minecraft.client.resources.sounds.SoundInstance s) { SINCE.add(s.getLocation().getPath()); }
        @Override public void playDelayed(net.minecraft.client.resources.sounds.SoundInstance s, int ticks) { SINCE.add(s.getLocation().getPath()); }
        @Override public void queueTickingSound(net.minecraft.client.resources.sounds.TickableSoundInstance s) { SINCE.add(s.getLocation().getPath()); }
        @Override public void updateSource(Camera c) {}
        @Override public void stop() {}
        @Override public void stop(net.minecraft.resources.ResourceLocation a, net.minecraft.sounds.SoundSource b) {}
        @Override public void pause() {}
        @Override public void resume() {}
        @Override public void tick(boolean paused) {}
    }

    static final class NoLight extends net.minecraft.client.renderer.LightTexture { NoLight() { super(null, null); } @Override public void tick() {} }

    /** The world's renderer with nothing to draw into: its events, cracks and particles are still its own. */
    /** No pictures of particles are loaded, so none that needs one is made. */
    static final class Unlit extends net.minecraft.client.particle.ParticleEngine {
        Unlit(ClientLevel level, net.minecraft.client.renderer.texture.TextureManager textures) { super(level, textures); }
        @Override public net.minecraft.client.particle.Particle createParticle(net.minecraft.core.particles.ParticleOptions what, double x, double y, double z, double vx, double vy, double vz) { return null; }
    }
    static final class Unseen extends net.minecraft.client.renderer.LevelRenderer {
        Unseen() { super(null, null, null, null); }
        @Override public void blockChanged(net.minecraft.world.level.BlockGetter l, net.minecraft.core.BlockPos p, net.minecraft.world.level.block.state.BlockState a, net.minecraft.world.level.block.state.BlockState b, int flags) {}
        @Override public void setBlockDirty(net.minecraft.core.BlockPos p, net.minecraft.world.level.block.state.BlockState a, net.minecraft.world.level.block.state.BlockState b) {}
        @Override public void setSectionDirtyWithNeighbors(int x, int y, int z) {}
        @Override public void onChunkLoaded(net.minecraft.world.level.ChunkPos p) {}
        @Override public void allChanged() {}
        @Override public boolean isSectionCompiled(net.minecraft.core.BlockPos p) { return true; }
        @Override public void tick() {}
    }

    /** A word of input goes where the window would have put it: the game's own keyboard and mouse handlers, which
     *  hand it to the open screen or to the key mappings. */
    static void input(String what) throws Exception {
        if (what.isEmpty()) return;
        String[] p = what.split(":", 2);
        switch (p[0]) {
            case "down" -> press(p[1], 1);
            case "up" -> press(p[1], 0);
            case "click" -> { press(p[1], 1); press(p[1], 0); }
            case "cursor" -> {
                var at = p[1].split(",");
                Vanilla.set(mc.mouseHandler, MouseHandler.class, "xpos", Double.parseDouble(at[0]));
                Vanilla.set(mc.mouseHandler, MouseHandler.class, "ypos", Double.parseDouble(at[1]));
            }
            case "turn" -> { var by = p[1].split(","); if (mc.player != null && mc.screen == null) mc.player.turn(Double.parseDouble(by[0]), Double.parseDouble(by[1])); }
            default -> throw new IllegalArgumentException(what);
        }
    }

    static void press(String name, int action) throws Exception {
        if (name.equals("key.escape")) { Vanilla.call(KeyboardHandler.class, mc.keyboardHandler, "keyPress", 0L, 256, 0, action, 0); return; }
        var on = (com.mojang.blaze3d.platform.InputConstants.Key) Vanilla.get(key(name), KeyMapping.class, "key");
        if (on.getType() == com.mojang.blaze3d.platform.InputConstants.Type.MOUSE) {
            // A click on a screen is handed to the screen as `MouseHandler.onPress` hands it, which here reaches nothing.
            if (mc.screen != null) {
                var window = mc.getWindow();
                double x = (double) Vanilla.get(mc.mouseHandler, MouseHandler.class, "xpos") * window.getGuiScaledWidth() / window.getScreenWidth();
                double y = (double) Vanilla.get(mc.mouseHandler, MouseHandler.class, "ypos") * window.getGuiScaledHeight() / window.getScreenHeight();
                if (action == 1) mc.screen.mouseClicked(x, y, on.getValue()); else mc.screen.mouseReleased(x, y, on.getValue());
                return;
            }
            Vanilla.call(MouseHandler.class, mc.mouseHandler, "onPress", 0L, on.getValue(), action, 0);
        } else {
            if (action == 1) org.lwjgl.glfw.GLFW.DOWN.add(on.getValue()); else org.lwjgl.glfw.GLFW.DOWN.remove(on.getValue());
            Vanilla.call(KeyboardHandler.class, mc.keyboardHandler, "keyPress", 0L, on.getValue(), 0, action, 0);
        }
    }

    @SuppressWarnings("unchecked")
    static KeyMapping key(String name) { return ((Map<String, KeyMapping>) Vanilla.get(null, KeyMapping.class, "ALL")).get(name); }

    static String state() {
        LocalPlayer me = mc.player;
        if (me == null) return "{}";
        var s = new StringBuilder("{\"pos\":[").append(me.getX()).append(',').append(me.getY()).append(',').append(me.getZ());
        s.append("],\"look\":[").append(me.getYRot()).append(',').append(me.getXRot());
        s.append("],\"ground\":").append(me.onGround()).append(",\"health\":").append(me.getHealth()).append(",\"food\":").append(me.getFoodData().getFoodLevel());
        s.append(",\"slot\":").append(me.getInventory().selected).append(",\"screen\":\"").append(mc.screen == null ? "" : mc.screen.getClass().getSimpleName()).append("\"}");
        return s.toString();
    }
}
