import com.mojang.blaze3d.font.*;
import com.mojang.blaze3d.platform.*;
import com.mojang.blaze3d.systems.RenderSystem;
import com.mojang.blaze3d.vertex.*;
import io.netty.buffer.*;
import java.io.*;
import java.nio.file.Path;
import java.util.*;
import net.minecraft.client.*;
import net.minecraft.client.gui.*;
import net.minecraft.client.gui.font.*;
import net.minecraft.client.gui.font.glyphs.*;
import net.minecraft.client.gui.screens.Screen;
import net.minecraft.client.gui.screens.inventory.InventoryScreen;
import net.minecraft.client.multiplayer.*;
import net.minecraft.client.player.LocalPlayer;
import net.minecraft.client.renderer.*;
import net.minecraft.client.renderer.texture.*;
import net.minecraft.client.resources.*;
import net.minecraft.client.resources.model.BakedModel;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.registries.*;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.chat.Component;
import net.minecraft.network.protocol.game.*;
import net.minecraft.resources.ResourceLocation;
import net.minecraft.server.packs.resources.ResourceManager;
import net.minecraft.stats.StatsCounter;
import net.minecraft.world.InteractionHand;
import net.minecraft.world.effect.MobEffectInstance;
import net.minecraft.world.entity.LivingEntity;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.inventory.AbstractContainerMenu;
import net.minecraft.world.item.*;
import net.minecraft.world.item.alchemy.*;
import net.minecraft.world.item.component.*;
import net.minecraft.world.item.crafting.RecipeManager;
import org.joml.Vector3f;

/** Every screen the game can open and every state of its HUD, each drawn by vanilla itself: every rectangle in order, with its picture, corners and colours. */
final class EveryScreen {
    static final int W = Screens.W, H = Screens.H;
    private static final Class<?> MC = Minecraft.class;

    /** Holds no sound, blurs nothing and never touches the mouse: the few things a screen does besides drawing. */
    static final class Quiet extends net.minecraft.client.sounds.SoundManager { Quiet() { super(null); } @Override public void play(net.minecraft.client.resources.sounds.SoundInstance s) {} @Override public void resume() {} @Override public void stop() {} @Override public void pause() {} @Override public void tick(boolean b) {} @Override public List<String> getAvailableSoundDevices() { return List.of(); } @Override public void updateSourceVolume(net.minecraft.sounds.SoundSource s, float f) {} }
    static final class Lens extends GameRenderer { Lens() { super(null, null, null, null); } @Override public void processBlurEffect(float f) {} }
    static final class Still extends MouseHandler { Still() { super(null); } @Override public void releaseMouse() {} @Override public void grabMouse() {} }
    static final class NoMusic extends net.minecraft.client.sounds.MusicManager { NoMusic() { super(null); } @Override public void stopPlaying(net.minecraft.sounds.Music m) {} @Override public void stopPlaying() {} @Override public void tick() {} }
    static final class NoSplash extends SplashManager { NoSplash() { super(null); } @Override public net.minecraft.client.gui.components.SplashRenderer getSplash() { return null; } } // one of hundreds, by chance
    static final class Host extends net.minecraft.client.server.IntegratedServer { Host() { super(null, null, null, null, null, null, null); } @Override public net.minecraft.world.level.GameType getDefaultGameType() { return net.minecraft.world.level.GameType.SURVIVAL; }
        @Override public net.minecraft.world.level.storage.WorldData getWorldData() { return (net.minecraft.world.level.storage.WorldData) java.lang.reflect.Proxy.newProxyInstance(Host.class.getClassLoader(), new Class<?>[] { net.minecraft.world.level.storage.WorldData.class }, (self, m, a) -> m.getReturnType() == boolean.class ? false : null); } }
    static final class Keys extends com.mojang.authlib.yggdrasil.YggdrasilAuthenticationService { Keys() { super(java.net.Proxy.NO_PROXY); } @Override public com.mojang.authlib.yggdrasil.ServicesKeySet getServicesKeySet() { return com.mojang.authlib.yggdrasil.ServicesKeySet.EMPTY; } }
    static final class NoPacks extends net.minecraft.client.resources.server.DownloadedPackSource { NoPacks() { super(null, null, null); } @Override public void cleanupAfterDisconnect() {} }
    static final class Task extends com.mojang.realmsclient.util.task.LongRunningTask { @Override public void run() {} @Override public Component getTitle() { return Component.literal(WORDS.get(0)); } }
    static final class NoTarget extends com.mojang.blaze3d.pipeline.RenderTarget { NoTarget() { super(false); } @Override public void bindWrite(boolean b) {} }
    static final class NoSky extends PanoramaRenderer { NoSky() { super(null); } @Override public void render(GuiGraphics g, int w, int h, float a, float b) {} }

    static void start() throws Exception {
        Stage.open = 15;
        // Nobody is called. The game's own thread is turned away at once; one beside it gets a line that never answers, so what waits is always drawn waiting.
        silence = new java.net.ServerSocket(0, 4096, java.net.InetAddress.getLoopbackAddress());
        var game = Thread.currentThread();
        java.net.ProxySelector.setDefault(new java.net.ProxySelector() {
            @Override public List<java.net.Proxy> select(java.net.URI to) { return List.of(new java.net.Proxy(java.net.Proxy.Type.HTTP, new java.net.InetSocketAddress(java.net.InetAddress.getLoopbackAddress(), Thread.currentThread() == game ? 9 : silence.getLocalPort()))); }
            @Override public void connectFailed(java.net.URI to, java.net.SocketAddress by, java.io.IOException why) {}
        });
        // What is read from disk beside the game is there at once, never on some later frame.
        Vanilla.set(null, net.minecraft.Util.class, "BACKGROUND_EXECUTOR", com.google.common.util.concurrent.MoreExecutors.newDirectExecutorService());
        Screens.start();
        AskEntities.codec = GameProtocols.CLIENTBOUND_TEMPLATE.bind(RegistryFriendlyByteBuf.decorator(Stage.access)).codec();
        for (String quiet : new String[] { "net.minecraft.client", "com.mojang.realmsclient" }) org.apache.logging.log4j.core.config.Configurator.setLevel(quiet, org.apache.logging.log4j.Level.OFF); // it can save no settings, and says so each time
        var mc = Vanilla.minecraft;
        for (var swap : Map.of("gameRenderer", Lens.class, "mouseHandler", Still.class).entrySet()) { // the same, but still
            Object was = Vanilla.get(mc, MC, swap.getKey()), now = Vanilla.blank(swap.getValue());
            for (Class<?> c = swap.getValue().getSuperclass(); c != Object.class; c = c.getSuperclass()) for (var f : c.getDeclaredFields()) if (!java.lang.reflect.Modifier.isStatic(f.getModifiers())) {
                if (f.getType() == double.class) Vanilla.UNSAFE.putDouble(now, Vanilla.UNSAFE.objectFieldOffset(f), Vanilla.UNSAFE.getDouble(was, Vanilla.UNSAFE.objectFieldOffset(f)));
                else if (f.getType() == int.class) Vanilla.UNSAFE.putInt(now, Vanilla.UNSAFE.objectFieldOffset(f), Vanilla.UNSAFE.getInt(was, Vanilla.UNSAFE.objectFieldOffset(f)));
                else if (!f.getType().isPrimitive()) Vanilla.UNSAFE.putObject(now, Vanilla.UNSAFE.objectFieldOffset(f), Vanilla.UNSAFE.getObject(was, Vanilla.UNSAFE.objectFieldOffset(f)));
            }
            Vanilla.set(mc, MC, swap.getKey(), now);
        }
        Vanilla.set(mc, MC, "soundManager", Vanilla.blank(Quiet.class));
        Vanilla.set(null, Screen.class, "PANORAMA", Vanilla.blank(NoSky.class));
        Vanilla.set(mc, MC, "musicManager", Vanilla.blank(NoMusic.class));
        Vanilla.set(mc, MC, "profileFuture", java.util.concurrent.CompletableFuture.completedFuture(null));
        Vanilla.set(mc, MC, "mainRenderTarget", Vanilla.blank(NoTarget.class));
        Vanilla.set(mc, MC, "downloadedPackSource", Vanilla.blank(NoPacks.class));
        var monitors = Vanilla.blank(ScreenManager.class);
        // One screen to stand on, as anyone who plays has: without it the video settings say there is none.
        var monitor = Vanilla.blank(Monitor.class); var mode = new VideoMode(1920, 1080, 8, 8, 8, 60);
        Vanilla.set(monitor, Monitor.class, "videoModes", List.of(mode)); Vanilla.set(monitor, Monitor.class, "currentMode", mode);
        Vanilla.set(monitors, ScreenManager.class, "monitors", new it.unimi.dsi.fastutil.longs.Long2ObjectOpenHashMap<>(Map.of(1L, monitor)));
        Vanilla.set(mc.getWindow(), Window.class, "preferredFullscreenVideoMode", Optional.empty());
        Vanilla.set(mc.getWindow(), Window.class, "screenManager", monitors);
        Vanilla.set(mc, MC, "authenticationService", Vanilla.blank(Keys.class));
        Vanilla.set(mc, net.minecraft.util.thread.BlockableEventLoop.class, "pendingRunnables", new java.util.concurrent.ConcurrentLinkedQueue<>());
        Vanilla.set(mc, MC, "running", true); // or it takes the largest GUI scale to be two thousand million
        Vanilla.set(mc, MC, "splashManager", Vanilla.blank(NoSplash.class));
        Vanilla.set(mc, MC, "gpuWarnlistManager", new GpuWarnlistManager());
        var user = new User("TruthRecorder", new UUID(0, 0), "", Optional.empty(), Optional.empty(), User.Type.MSA);
        Vanilla.set(mc, MC, "user", user);
        Vanilla.set(mc, MC, "languageManager", new net.minecraft.client.resources.language.LanguageManager("en_us", l -> {}));
        Vanilla.set(mc, MC, "fixerUpper", net.minecraft.util.datafix.DataFixers.getDataFixer());
        Vanilla.set(mc, MC, "launchedVersion", "1.21.1"); Vanilla.set(mc, MC, "versionType", "release");
        Vanilla.set(mc, MC, "allowsMultiplayer", true); Vanilla.set(mc, MC, "allowsChat", true);
        Vanilla.set(mc, MC, "userApiService", com.mojang.authlib.minecraft.UserApiService.OFFLINE);
        Vanilla.set(mc, MC, "playerSocialManager", new net.minecraft.client.gui.screens.social.PlayerSocialManager(mc, com.mojang.authlib.minecraft.UserApiService.OFFLINE));
        Path home = java.nio.file.Files.createTempDirectory("ask"); // three worlds are saved in it
        Vanilla.set(mc, MC, "gameDirectory", home.toFile());
        TimeZone.setDefault(TimeZone.getTimeZone("UTC")); Locale.setDefault(Locale.UK); // days before months, and 24 hours
        for (int i = 0; i < 3; i++) saved(home.resolve("saves/world" + i), List.of("A first world", "Made for building", "The hard one").get(i), i);
        Vanilla.set(mc, MC, "levelSource", net.minecraft.world.level.storage.LevelStorageSource.createDefault(home.resolve("saves")));
        Vanilla.set(mc, MC, "directoryValidator", net.minecraft.world.level.storage.LevelStorageSource.parseValidator(home.resolve("allowed")));
        Vanilla.set(mc, MC, "hotbarManager", new HotbarManager(home, mc.getFixerUpper()));
        Vanilla.set(mc, MC, "telemetryManager", new net.minecraft.client.telemetry.ClientTelemetryManager(mc, com.mojang.authlib.minecraft.UserApiService.OFFLINE, user));
        Vanilla.set(mc, MC, "reportingContext", net.minecraft.client.multiplayer.chat.report.ReportingContext.create(net.minecraft.client.multiplayer.chat.report.ReportEnvironment.local(), com.mojang.authlib.minecraft.UserApiService.OFFLINE));
        Vanilla.set(mc, MC, "realmsDataFetcher", new com.mojang.realmsclient.gui.RealmsDataFetcher(com.mojang.realmsclient.client.RealmsClient.create(mc)));
        Vanilla.set(mc, MC, "toast", new net.minecraft.client.gui.components.toasts.ToastComponent(mc));
        Vanilla.set(Stage.connection, ClientCommonPacketListenerImpl.class, "connection", new net.minecraft.network.Connection(net.minecraft.network.protocol.PacketFlow.CLIENTBOUND));
        Vanilla.set(Stage.connection, ClientCommonPacketListenerImpl.class, "serverLinks", net.minecraft.server.ServerLinks.EMPTY);
        Vanilla.set(Stage.connection, ClientPacketListener.class, "suggestionsProvider", new ClientSuggestionProvider(Stage.connection, mc));
        Vanilla.set(Stage.connection, ClientPacketListener.class, "commands", new com.mojang.brigadier.CommandDispatcher<>());
        Vanilla.set(Stage.connection, ClientPacketListener.class, "advancements", new ClientAdvancements(mc, null));
        packs = new net.minecraft.server.packs.repository.PackRepository(new ClientPackSource(home, new net.minecraft.world.level.validation.DirectoryValidator(p -> true)));
        packs.reload();
        Vanilla.set(mc, MC, "resourcePackRepository", packs);
        net.minecraft.Util.timeSource = () -> clock; // what moves by itself stands where it does this long after the game began
    }
    static long clock;
    private static final long SAVED = 1_700_000_000_000L;
    private static java.net.ServerSocket silence;
    /** What the list of worlds reads of a saved one. */
    private static void saved(Path to, String name, int n) throws IOException {
        var data = new net.minecraft.nbt.CompoundTag(); var version = new net.minecraft.nbt.CompoundTag(); var level = new net.minecraft.nbt.CompoundTag();
        version.putInt("Id", 3955); version.putString("Name", "1.21.1"); version.putString("Series", "main"); version.putBoolean("Snapshot", false);
        level.put("Version", version); level.putInt("version", 19133); level.putInt("DataVersion", 3955); level.putString("LevelName", name); level.putLong("LastPlayed", SAVED - n * 86_400_000L);
        level.putInt("GameType", n == 1 ? 1 : 0); level.putBoolean("hardcore", n == 2); level.putBoolean("allowCommands", n == 1); level.putByte("Difficulty", (byte) 2);
        data.put("Data", level);
        java.nio.file.Files.createDirectories(to);
        WORLDS.add(to.getFileName() + "|" + name + "|" + level.getLong("LastPlayed") + "|" + level.getInt("GameType") + "|" + level.getBoolean("hardcore") + "|" + level.getBoolean("allowCommands"));
        net.minecraft.nbt.NbtIo.writeCompressed(data, to.resolve("level.dat"));
    }
    /** A world whose file is broken and whose backup is whole: file, when it was written and what is wrong with it, as the question's words. */
    private static net.minecraft.world.level.storage.LevelStorageSource.LevelStorageAccess damaged(Minecraft mc) throws IOException {
        var access = mc.getLevelSource().createAccess("a_world");
        Path at = access.getLevelPath(net.minecraft.world.level.storage.LevelResource.ROOT), now = at.resolve("level.dat"), old = at.resolve("level.dat_old");
        int others = WORLDS.size(); saved(at, "A broken world", 0); WORLDS.subList(others, WORLDS.size()).clear();
        java.nio.file.Files.move(now, old); java.nio.file.Files.write(now, new byte[64]);
        java.nio.file.Files.setLastModifiedTime(now, java.nio.file.attribute.FileTime.fromMillis(SAVED)); java.nio.file.Files.setLastModifiedTime(old, java.nio.file.attribute.FileTime.fromMillis(SAVED - 86_400_000L));
        String wrong = ""; try { access.getSummary(access.getDataTag()); } catch (Exception e) { wrong = e.getMessage(); }
        DAMAGED.add("level.dat|" + SAVED + "|" + wrong); DAMAGED.add("level.dat_old|" + (SAVED - 86_400_000L) + "|");
        return access;
    }
    private static final List<String> DAMAGED = new ArrayList<>();
    static net.minecraft.server.packs.repository.PackRepository packs;

    /** Every screen class in the game that is a screen of its own. */
    static List<Class<? extends Screen>> all() throws Exception {
        var found = new ArrayList<Class<? extends Screen>>();
        try (var jar = new java.util.zip.ZipFile(new File(Screen.class.getProtectionDomain().getCodeSource().getLocation().toURI()))) {
            for (var e : Collections.list(jar.entries())) {
                if (!e.getName().endsWith(".class") || !e.getName().contains("creen")) continue;
                Class<?> c;
                try { c = Class.forName(e.getName().replace('/', '.').replace(".class", ""), false, Screen.class.getClassLoader()); } catch (LinkageError x) { continue; }
                if (Screen.class.isAssignableFrom(c) && !java.lang.reflect.Modifier.isAbstract(c.getModifiers())) found.add(c.asSubclass(Screen.class));
            }
        }
        found.sort(Comparator.comparing(Class::getName));
        return found;
    }
    static final List<String> WORDS = List.of("A title of its own", "What is said below it runs on for so long that it has to be broken over more than one line in the middle of the window.", "First answer", "Second answer", "One more line");

    /** What a screen is handed when it is made, by the kind of thing it asks for. */
    static Object given(Class<?> t, int[] word, boolean yes, int deep) throws Exception {
        var mc = Vanilla.minecraft;
        if (t == Component.class || t == net.minecraft.network.chat.MutableComponent.class) return Component.literal(word(word));
        if (t == String.class) return word(word);
        if (t == boolean.class) { if (deep > 0 || now == null) return yes; boolean b = (now.answers >> now.yes.size() & 1) == 0; now.yes.add(b ? 1 : 0); return b; }
        if (t == int.class) return 0;
        if (t == long.class) return 0L;
        if (t == Options.class) return mc.options;
        if (t == Minecraft.class) return mc;
        if (t == Screen.class) { var s = new net.minecraft.client.gui.screens.TitleScreen(false); s.init(mc, W, H); return s; }
        if (t == Optional.class) return Optional.empty();
        if (t == OptionalLong.class) return OptionalLong.empty();
        if (t == List.class || t == Collection.class) return List.of();
        if (t == com.google.common.collect.ImmutableList.class) return com.google.common.collect.ImmutableList.of();
        if (t == Player.class || t == LocalPlayer.class) return mc.player;
        if (t == java.net.URI.class) return java.net.URI.create("https://example.com/a/page");
        if (t == ResourceLocation.class) return ResourceLocation.withDefaultNamespace("textures/gui/title/realms.png");
        if (t == UUID.class) return new UUID(0, 0);
        if (t == Path.class) return mc.gameDirectory.toPath();
        if (t == net.minecraft.world.flag.FeatureFlagSet.class) return net.minecraft.world.flag.FeatureFlags.VANILLA_SET;
        if (t == net.minecraft.client.resources.language.LanguageManager.class) return mc.getLanguageManager();
        if (t == net.minecraft.client.multiplayer.chat.report.ReportingContext.class) return mc.getReportingContext();
        if (t == net.minecraft.core.RegistryAccess.class) return Stage.access;
        if (t == com.mojang.datafixers.DataFixer.class) return mc.getFixerUpper();
        if (t == net.minecraft.server.ServerLinks.class) return new net.minecraft.server.ServerLinks(List.of(net.minecraft.server.ServerLinks.KnownLinkType.BUG_REPORT.create(java.net.URI.create("https://example.com/bugs")), net.minecraft.server.ServerLinks.KnownLinkType.WEBSITE.create(java.net.URI.create("https://example.com"))));
        if (t == net.minecraft.world.level.storage.LevelStorageSource.LevelStorageAccess.class) { if (world == null) world = damaged(mc); return world; }
        if (t == net.minecraft.server.packs.repository.PackRepository.class) return packs;
        if (t == net.minecraft.client.gui.screens.worldselection.WorldCreationContext.class) return new net.minecraft.client.gui.screens.worldselection.WorldCreationContext(
            new net.minecraft.world.level.levelgen.WorldOptions(0, true, false), new net.minecraft.core.MappedRegistry<>(Registries.LEVEL_STEM, com.mojang.serialization.Lifecycle.stable()).freeze(), net.minecraft.world.level.levelgen.presets.WorldPresets.createNormalWorldDimensions(Stage.access), Stage.joined, Vanilla.blank(net.minecraft.server.ReloadableServerResources.class), net.minecraft.world.level.WorldDataConfiguration.DEFAULT);
        if (t == net.minecraft.client.telemetry.WorldSessionTelemetryManager.class) return mc.getTelemetryManager().createWorldSessionManager(false, null, null);
        if (t == ClientAdvancements.class) return mc.getConnection().getAdvancements();
        if (t == ClientCommonPacketListenerImpl.class) return mc.getConnection();
        if (t == net.minecraft.world.level.GameRules.class) return new net.minecraft.world.level.GameRules();
        if (t == net.minecraft.world.level.BaseCommandBlock.class) return new net.minecraft.world.entity.vehicle.MinecartCommandBlock(net.minecraft.world.entity.EntityType.COMMAND_BLOCK_MINECART, mc.level).getCommandBlock();
        if (t == net.minecraft.world.entity.animal.horse.AbstractHorse.class) return net.minecraft.world.entity.EntityType.HORSE.create(mc.level);
        if (t == net.minecraft.world.level.LevelSettings.class) return new net.minecraft.world.level.LevelSettings("New World", net.minecraft.world.level.GameType.SURVIVAL, false, net.minecraft.world.Difficulty.NORMAL, false, new net.minecraft.world.level.GameRules(), net.minecraft.world.level.WorldDataConfiguration.DEFAULT);
        if (t == com.mojang.realmsclient.dto.RealmsServer.class) return com.mojang.realmsclient.dto.RealmsServer.parse("{\"id\":1,\"name\":\"A realm\",\"motd\":\"What it is about\",\"state\":\"OPEN\",\"owner\":\"TruthRecorder\",\"ownerUUID\":\"00000000-0000-0000-0000-000000000000\",\"daysLeft\":20,\"maxPlayers\":10,\"activeSlot\":1,\"worldType\":\"NORMAL\",\"compatibility\":\"COMPATIBLE\",\"players\":[]}");
        if (t == com.mojang.realmsclient.util.task.LongRunningTask.class) return new Task();
        if (t == java.util.function.Supplier.class) return (java.util.function.Supplier<Object>) () -> net.minecraft.client.resources.DefaultPlayerSkin.get(new UUID(0, 0));
        if (t == net.minecraft.world.level.storage.LevelVersion.class) return Vanilla.call(t, null, "parse", new com.mojang.serialization.Dynamic<>(net.minecraft.nbt.NbtOps.INSTANCE, new net.minecraft.nbt.CompoundTag()));
        if (t == net.minecraft.world.item.ItemStack.class) return new ItemStack(Items.WRITABLE_BOOK);
        if (t.isEnum()) return t.getEnumConstants()[0];
        if (t.isArray()) { Object a = java.lang.reflect.Array.newInstance(t.getComponentType(), 1); java.lang.reflect.Array.set(a, 0, given(t.getComponentType(), word, yes, deep)); return a; }
        if (t.isInstance(((Stage) Stage.connection.getLevel()).held)) return ((Stage) Stage.connection.getLevel()).held;
        if (net.minecraft.world.level.block.entity.BlockEntity.class.isAssignableFrom(t)) for (var kind : BuiltInRegistries.BLOCK_ENTITY_TYPE) {
            var state = ((Set<net.minecraft.world.level.block.Block>) Vanilla.get(kind, net.minecraft.world.level.block.entity.BlockEntityType.class, "validBlocks")).iterator().next().defaultBlockState();
            var be = kind.create(Stage.AT, state);
            if (t.isInstance(be)) { be.setLevel(mc.level); return be; }
        }
        if (t.isInterface()) return java.lang.reflect.Proxy.newProxyInstance(t.getClassLoader(), new Class<?>[] { t }, (self, m, a) -> m.getReturnType() == boolean.class ? false : m.getName().equals("toString") ? "nobody" : null);
        if (deep > 4) throw new IllegalStateException("nothing to hand it for a " + t.getSimpleName());
        return made(t, word, yes, deep + 1);
    }
    static net.minecraft.world.level.storage.LevelStorageSource.LevelStorageAccess world;
    private static String word(int[] at) { String w = WORDS.get(Math.min(at[0]++, WORDS.size() - 1)); now.words.add(w); return w; }
    /** One of a class, by whichever of its constructors can be handed all it asks for. */
    static Object made(Class<?> c, int[] word, boolean yes, int deep) throws Exception {
        if (c == net.minecraft.client.gui.components.PopupScreen.class) return new net.minecraft.client.gui.components.PopupScreen.Builder((Screen) given(Screen.class, word, yes, deep), Component.literal(WORDS.get(0))).setMessage(Component.literal(WORDS.get(1))).addButton(Component.literal(WORDS.get(2)), p -> {}).addButton(Component.literal(WORDS.get(3)), p -> {}).build();
        if (java.lang.reflect.Modifier.isAbstract(c.getModifiers())) for (var sub : all()) if (c.isAssignableFrom(sub)) return made(sub, word, yes, deep);
        var makes = c.getDeclaredConstructors();
        Arrays.sort(makes, Comparator.comparingInt(m -> -m.getParameterCount()));
        String why = "";
        int first = word[0];
        for (var m : makes) try {
            word[0] = first;
            m.setAccessible(true);
            if (deep == 0) { now.words.clear(); now.yes.clear(); }
            var with = new Object[m.getParameterCount()];
            for (int i = 0; i < with.length; i++) with[i] = given(m.getParameterTypes()[i], word, yes, deep);
            return m.newInstance(with);
        } catch (Exception | LinkageError t) { why += " | " + why(t); }
        throw new IllegalStateException(c.getSimpleName() + ": " + why);
    }
    static String why(Throwable t) { while (t.getCause() != null) t = t.getCause(); var at = t.getStackTrace(); return t.toString().replace("java.lang.", "") + (t instanceof IllegalStateException && at.length > 0 && at[0].getClassName().equals("EveryScreen") ? "" : at.length == 0 ? "" : " @ " + at[0] + " < " + at[Math.min(1, at.length - 1)]); }


    /** One question: a screen (or none, for the HUD alone), who is told what beforehand, and what is done to it by hand. */
    static final class Ask {
        final String screen, kind; final Class<?> type;
        final List<byte[]> told = new ArrayList<>(); // as a server sends it; none when no world is open
        final List<int[]> done = new ArrayList<>(); // what by the mouse or a key: { 0 pressed, x, y, 0 }, { 1 turned the wheel, x, y, by }, { 2 a key, which, 0, 0 }, { 3 a letter, which, 0, 0 }
        final List<String> words = new ArrayList<>(); final List<Integer> yes = new ArrayList<>(); // what the screen was handed, in order
        int answers, ticks = 40, x = W / 2, y = H / 2, held;
        List<Integer> quads; String shown;
        Ask(Class<?> type, String kind) { this.type = type; screen = type == null ? "" : type.getName().replaceAll(".*\\.", ""); this.kind = kind; }
        Ask but(String kind) { var a = new Ask(type, kind); a.told.addAll(told); a.done.addAll(done); a.answers = answers; a.ticks = ticks; a.x = x; a.y = y; a.held = held; return a; }
        Ask tell(net.minecraft.network.protocol.Packet<?>... all) { for (var p : all) told.add(BlockEntities.encode(p)); return this; }
        Ask at(int x, int y) { this.x = x; this.y = y; return this; }
        Ask after(int ticks) { this.ticks = ticks; return this; }
        Ask key(int k) { held = k; return this; }
        @Override public String toString() { return (screen.isEmpty() ? "HUD" : screen) + ": " + kind; }
    }
    static { BufferUploader.WHO = () -> new Object[] { EveryScreen.ended == null ? who() : "", EveryScreen.ended }; }
    static Ask now; // the one being asked
    static final Map<String, Integer> textures = new LinkedHashMap<>();
    static final Map<java.nio.ByteBuffer, Integer> quads = new LinkedHashMap<>();

    /** The game's own buffers, that also write down which of its functions drew what into them. */
    static final class Signed extends MultiBufferSource.BufferSource {
        final Map<RenderType, List<Object[]>> by = new LinkedHashMap<>(); // from which corner on, and who
        Signed(ByteBufferBuilder shared, SequencedMap<RenderType, ByteBufferBuilder> fixed) { super(shared, fixed); }
        static Signed of() { var b = new RenderBuffers(1).bufferSource(); return new Signed((ByteBufferBuilder) Vanilla.get(b, MultiBufferSource.BufferSource.class, "sharedBuffer"), (SequencedMap<RenderType, ByteBufferBuilder>) Vanilla.get(b, MultiBufferSource.BufferSource.class, "fixedBuffers")); }
        @Override public VertexConsumer getBuffer(RenderType t) {
            if (lastSharedType != null && lastSharedType != t && !fixedBuffers.containsKey(t)) ended = by.remove(lastSharedType); // the one before is drawn first
            VertexConsumer b = super.getBuffer(t);
            ended = null;
            by.computeIfAbsent(t, k -> new ArrayList<>()).add(new Object[] { count(b), who() });
            return b;
        }
        static int count(Object builder) { return Vanilla.UNSAFE.getInt(builder, Vanilla.UNSAFE.objectFieldOffset(Vanilla.field(BufferBuilder.class, "vertices"))); }
        @Override public void endBatch(RenderType t) { ended = by.remove(t); super.endBatch(t); ended = null; }
        @Override public void endLastBatch() { if (lastSharedType != null) ended = by.remove(lastSharedType); super.endLastBatch(); ended = null; }
        @Override public void endBatch() { endLastBatch(); for (RenderType t : fixedBuffers.keySet()) endBatch(t); }
    }
    static List<Object[]> ended;
    private static final StackWalker UP = StackWalker.getInstance();
    /** The function that draws: the nearest one up that is no tool for drawing. */
    static String who() {
        if (warming) return "?";
        return UP.walk(s -> { for (var i = s.iterator(); i.hasNext(); ) { var f = i.next(); String n = NAMES.computeIfAbsent(f.getClassName(), k -> new HashMap<>()).computeIfAbsent(f.getMethodName(), m -> { String name = f.getClassName().replaceAll(".*\\.", "") + "." + m; return !f.getClassName().matches("net\\.minecraft\\.client\\.gui\\..*|com\\.mojang\\.realmsclient\\..*|net\\.minecraft\\.realms\\..*") || TOOLS.matcher(name).find() ? "" : name; }); if (!n.isEmpty()) return n; } return "?"; });
    }
    private static final Map<String, Map<String, String>> NAMES = new HashMap<>(); // "" for a tool
    private static boolean warming; // the first frame, that is thrown away
    private static final java.util.regex.Pattern TOOLS = java.util.regex.Pattern.compile("^(GuiGraphics|Font|ComponentRenderUtils|LayeredDraw|StringSplitter)\\b|lambda|^AbstractWidget\\.(render|renderScrollingString|renderString)$|^AbstractButton\\.renderString$");
    static final Map<String, Integer> whos = new LinkedHashMap<>();
    private static TextureAtlasSprite near; private static Object nearIn; // the next one is mostly of the same

    static NativeImage[] sheets;
    static final String[] SHEETS = { "ascii", "accented", "nonlatin_european", "ascii_sga", "asciillager" };
    /** Which file a letter's picture is from. */
    static String sheet(NativeImage of) throws IOException {
        if (sheets == null) { sheets = new NativeImage[SHEETS.length]; for (int i = 0; i < SHEETS.length; i++) try (InputStream in = Vanilla.resources.open(ResourceLocation.withDefaultNamespace("textures/font/" + SHEETS[i] + ".png"))) { sheets[i] = NativeImage.read(in); } }
        next: for (int i = 0; i < SHEETS.length; i++) {
            if (sheets[i].getWidth() != of.getWidth() || sheets[i].getHeight() != of.getHeight()) continue;
            for (int y = 0; y < of.getHeight(); y++) for (int x = 0; x < of.getWidth(); x++) if (of.getPixelRGBA(x, y) != sheets[i].getPixelRGBA(x, y)) continue next;
            return "textures/font/" + SHEETS[i] + ".png";
        }
        return "?";
    }
    private static final Map<NativeImage, String> known = new IdentityHashMap<>();

    /** Writes down what was drawn: each rectangle by its picture's file, its corners in GUI pixels, where on that file each is, and its colour. */
    static List<Integer> kept() throws IOException {
        var all = new ArrayList<Integer>();
        for (Object[] kept : BufferUploader.KEPT) {
            MeshData mesh = (MeshData) kept[0];
            var state = mesh.drawState(); var format = state.format(); var bytes = mesh.vertexBuffer().order(java.nio.ByteOrder.nativeOrder());
            if (state.mode() != VertexFormat.Mode.QUADS) throw new IllegalStateException("drawn in " + state.mode());
            boolean uv = format.contains(VertexFormatElement.UV0), coloured = format.contains(VertexFormatElement.COLOR), lit = format.contains(VertexFormatElement.NORMAL);
            var texture = uv ? Screens.byId.get((Integer) kept[1]) : null;
            int[] only = (int[]) kept[3]; float[] whole = (float[]) kept[2];
            List<Object[]> signed = (List<Object[]>) kept[6]; String who = (String) kept[5]; int next = 0;
            for (int q = 0; q + 3 < state.vertexCount(); q += 4) {
                while (signed != null && next < signed.size() && (Integer) signed.get(next)[0] <= q) who = (String) signed.get(next++)[1];
                float[] x = new float[4], y = new float[4], u = new float[4], v = new float[4]; int[] c = new int[4];
                for (int i = 0; i < 4; i++) {
                    int at = bytes.position() + (q + i) * format.getVertexSize();
                    x[i] = bytes.getFloat(at); y[i] = bytes.getFloat(at + 4);
                    if (uv) { int t = at + format.getOffset(VertexFormatElement.UV0); u[i] = bytes.getFloat(t); v[i] = bytes.getFloat(t + 4); }
                    for (int d = 0; d < 4; d++) c[i] |= Math.clamp(Math.round(whole[d] * (coloured ? bytes.get(at + format.getOffset(VertexFormatElement.COLOR) + d) & 255 : 255)), 0, 255) << 8 * d;
                }
                String file = uv || coloured ? "" : "?"; // with neither picture nor colour (the End's sky behind the credits) only its shader knows
                if (texture != null && !texture.white) {
                    file = texture.where.getPath();
                    var sprites = Vanilla.atlases.get(texture.where);
                    if (texture.made) file = "?";
                    else if (file.contains("enchanted_glint")) continue; // it moves over the item by itself
                    else if (sprites != null) {
                        float mu = (u[0] + u[2]) / 2, mv = (v[0] + v[2]) / 2;
                        TextureAtlasSprite s = near;
                        if (s == null || nearIn != sprites || mu < s.getU0() || mu > s.getU1() || mv < s.getV0() || mv > s.getV1()) s = null;
                        if (s == null) for (var o : sprites.values()) if (mu >= o.getU0() && mu <= o.getU1() && mv >= o.getV0() && mv <= o.getV1()) { s = o; break; }
                        near = s; nearIn = sprites;
                        if (s == null) file = "?";
                        else {
                            for (int i = 0; i < 4; i++) { u[i] = (u[i] - s.getU0()) / (s.getU1() - s.getU0()); v[i] = (v[i] - s.getV0()) / (s.getV1() - s.getV0()); }
                            file = "textures/" + (file.contains("atlas/gui") ? "gui/sprites/" : file.contains("mob_effects") ? "mob_effect/" : "") + s.contents().name().getPath() + ".png";
                        }
                    } else if (file.startsWith("letter/")) {
                        file = known.get(texture.image); if (file == null) known.put(texture.image, file = sheet(texture.image));
                        for (int i = 0; i < 4; i++) { u[i] = (texture.left + u[i] * texture.wide) / texture.image.getWidth(); v[i] = (texture.top + v[i] * texture.high) / texture.image.getHeight(); }
                    }
                }
                var b = java.nio.ByteBuffer.allocate(2 + 2 + 1 + 8 + 4 * 20);
                b.putShort((short) (int) textures.computeIfAbsent(file, k -> textures.size()));
                b.putShort((short) (int) whos.computeIfAbsent(who, k -> whos.size()));
                // How it is mixed: as paint, darkening (the edges of the view), turning over (the crosshair), or otherwise.
                b.put((byte) ((lit ? 1 : 0) | switch ((Integer) kept[4]) { case 0, 770771 -> 0; case 769 -> 8; case 775769 -> 16; default -> 2; } | (only != null ? 4 : 0)));
                // Held to a part of the window, in its own pixels from the upper left.
                if (only == null) b.putLong(0); else { b.putShort((short) only[0]); b.putShort((short) (2 * H - only[1] - only[3])); b.putShort((short) only[2]); b.putShort((short) only[3]); }
                for (int i = 0; i < 4; i++) { b.putFloat(x[i]); b.putFloat(y[i]); b.putFloat(u[i]); b.putFloat(v[i]); b.putInt(c[i]); }
                b.flip();
                all.add(quads.computeIfAbsent(b, k -> quads.size()));
            }
            mesh.close();
        }
        BufferUploader.KEPT.clear();
        return all;
    }

    private static GuiGraphics drawing(Minecraft mc) { return new GuiGraphics(mc, Signed.of()); }
    private static boolean c(Ask a, String name) { return a.type.getSimpleName().equals(name); }
    /** The saved worlds: folder, name, when last played (UTC, ms), game mode, hardcore, commands. */
    static final List<String> WORLDS = new ArrayList<>();
    static Screen open; static Screens.Seat seat;
    /** Sits down, is told all of it, opens the screen, does what is done to it, and draws. */
    static List<Integer> draw(Ask a) throws Exception {
        now = a; a.words.clear(); a.yes.clear();
        var mc = Vanilla.minecraft; var stage = (Stage) Vanilla.get(Stage.connection, ClientPacketListener.class, "level");
        clock = 100_000_000_000L; // long after the game began
        BufferUploader.KEPT.forEach(k -> ((MeshData) k[0]).close()); BufferUploader.KEPT.clear();
        org.lwjgl.opengl.GL11.only = null; RenderSystem.setShaderColor(1, 1, 1, 1);
        org.lwjgl.glfw.GLFW.DOWN.clear(); if (a.held != 0) org.lwjgl.glfw.GLFW.DOWN.add(a.held);
        Vanilla.set(mc, MC, "screen", null); Vanilla.set(mc, MC, "level", stage);
        Vanilla.set(mc, MC, "options", new Options(mc, new File("/nonexistent")));
        Vanilla.set(mc, MC, "toast", new net.minecraft.client.gui.components.toasts.ToastComponent(mc));
        Vanilla.set(mc, MC, "singleplayerServer", a.type == net.minecraft.client.gui.screens.ShareToLanScreen.class ? Vanilla.blank(Host.class) : null);
        Vanilla.set(Stage.connection, ClientPacketListener.class, "advancements", new ClientAdvancements(mc, mc.getTelemetryManager().createWorldSessionManager(false, null, null)));
        ((Map<?, ?>) Vanilla.get(Stage.connection, ClientPacketListener.class, "playerInfoMap")).clear();
        Vanilla.set(Stage.connection, ClientPacketListener.class, "listedPlayers", new LinkedHashSet<>());
        stage.clear(); stage.held = null; stage.block = net.minecraft.world.level.block.Blocks.AIR.defaultBlockState();
        seat = new Screens.Seat();
        for (byte[] raw : a.told) tell(seat.codec.decode(Unpooled.wrappedBuffer(raw)));
        if (a.told.isEmpty()) for (String f : new String[] { "level", "player", "cameraEntity", "gameMode" }) Vanilla.set(mc, MC, f, null);
        if (a.type != null && a.type != Told.class) {
            var s = (Screen) made(a.type, new int[1], true, 0);
            if (c(a, "SelectWorldScreen")) a.words.addAll(WORLDS); // it reads them from disk
            if (c(a, "RecoverWorldDataScreen")) a.words.addAll(DAMAGED);
            mc.setScreen(s);
        }
        open = mc.screen;
        for (int i = 0; i < a.ticks; i++) tick(a);
        for (int[] d : a.done) {
            if (mc.screen != open) return null;
            switch (d[0]) {
                case 0 -> { open.mouseClicked(d[1], d[2], 0); open.mouseReleased(d[1], d[2], 0); }
                case 1 -> open.mouseScrolled(d[1], d[2], 0, d[3]);
                case 2 -> { open.keyPressed(d[1], 0, 0); open.keyReleased(d[1], 0, 0); }
                default -> open.charTyped((char) d[1], 0);
            }
            tick(a);
        }
        if (mc.screen != open) return null; // it leads somewhere else
        // The second frame: a villager's offers show only from there on.
        for (int frame = 0; frame < 2; frame++) {
            warming = frame == 0;
            BufferUploader.KEPT.forEach(k -> ((MeshData) k[0]).close()); BufferUploader.KEPT.clear();
            var g = drawing(mc);
            if (!a.told.isEmpty()) { seat.gui.render(g, DeltaTracker.ONE); g.flush(); RenderSystem.clear(256, false); }
            if (open != null) open.renderWithTooltip(g, a.x, a.y, 1f);
            mc.getToasts().render(g);
            g.flush();
        }
        return kept();
    }
    private static void tick(Ask a) {
        clock += 50_000_000L;
        var mc = Vanilla.minecraft;
        if (!a.told.isEmpty()) { seat.gui.tick(false); if (seat.me.tickCount >= 0) seat.me.tickCount++; seat.me.getCooldowns().tick(); }
        if (mc.screen != null) mc.screen.tick();
    }
    /** What a packet does before the screen or the HUD is drawn from it. */
    static void tell(net.minecraft.network.protocol.Packet<?> packet) throws Exception {
        var mc = Vanilla.minecraft; var stage = (Stage) mc.level;
        if (packet instanceof ClientboundPlayerPositionPacket p) seat.me.setPos(p.getX(), p.getY(), p.getZ());
        else if (packet instanceof ClientboundBlockUpdatePacket p) {
            stage.block = p.getBlockState();
            stage.held = stage.block.getBlock() instanceof net.minecraft.world.level.block.EntityBlock b ? b.newBlockEntity(p.getPos(), stage.block) : null;
            if (stage.held != null) stage.held.setLevel(stage);
        } else if (packet instanceof ClientboundOpenScreenPacket || !seat.told(packet)) {
            if (packet instanceof ClientboundOpenScreenPacket) seat.told(packet);
            else ((net.minecraft.network.protocol.Packet<ClientGamePacketListener>) packet).handle(Stage.connection);
        }
        if (packet instanceof ClientboundLoginPacket p) Vanilla.set(stage.getLevelData(), ClientLevel.ClientLevelData.class, "hardcore", p.hardcore());
        if (seat.screen != null && seat.screen != mc.screen) { if (mc.screen == null || packet instanceof ClientboundOpenScreenPacket || packet instanceof ClientboundPlayerCombatKillPacket) Vanilla.set(mc, MC, "screen", seat.screen); }
        if (mc.screen != null) seat.screen = mc.screen;
        seat.menu = seat.me.containerMenu;
    }
    /** Stands for whichever screen what was told has opened. */
    static final class Told {}

    static final List<Ask> asks = new ArrayList<>();
    static final Map<String, String> not = new TreeMap<>();
    /** Keeps it when vanilla draws it the same twice, and not as another of the same screen. */
    static boolean keep(Ask a) {
        List<Integer> first;
        try {
            first = draw(a);
            if (first == null) return false;
            var words = List.copyOf(a.words); var yes = List.copyOf(a.yes);
            if (!first.equals(draw(a))) { not.put(a.toString(), "differs each time"); return false; }
            if (first.isEmpty()) { not.put(a.toString(), "draws nothing"); return false; }
        } catch (Exception | LinkageError t) { not.put(a.toString(), why(t)); return false; }
        for (Ask o : asks) if (o.screen.equals(a.screen) && o.quads.equals(first)) return false;
        a.quads = first; a.shown = open == null ? "HUD" : open.getClass().getName().replaceAll(".*\\.", ""); asks.add(a);
        return true;
    }

    /** All that can be pressed, turned or written in on the open screen, however deep in it. */
    static void found(net.minecraft.client.gui.components.events.GuiEventListener g, List<net.minecraft.client.gui.components.AbstractWidget> into) {
        if (g instanceof net.minecraft.client.gui.components.AbstractWidget w && w.visible && w.getX() + w.getWidth() / 2 < W && w.getY() + w.getHeight() / 2 < H && w.getX() >= 0 && w.getY() >= 0 && !into.contains(w)) into.add(w);
        if (g instanceof net.minecraft.client.gui.components.events.ContainerEventHandler c) for (var in : c.children()) found(in, into);
    }
    /** Buttons that only ever change the screen they are on. The others lead elsewhere, or do something outside of it. */
    private static boolean stays(net.minecraft.client.gui.components.AbstractWidget w) {
        String n = w.getClass().getName();
        return !(w instanceof net.minecraft.client.gui.components.Button) && !(w instanceof net.minecraft.client.gui.components.AbstractSelectionList) || w instanceof net.minecraft.client.gui.components.CycleButton || w instanceof net.minecraft.client.gui.components.LockIconButton
            || n.contains("PageButton") || n.contains("RecipeBook") || n.contains("inventory") && !(w.getClass() == net.minecraft.client.gui.components.Button.class) || w instanceof net.minecraft.client.gui.components.ImageButton && Vanilla.minecraft.player != null;
    }
    /** The screen as it opens, then with the mouse over each thing on it, and with each thing that changes it pressed. */
    static void around(Ask base) throws Exception {
        if (!keep(base)) return; // and it is still open
        var on = new ArrayList<net.minecraft.client.gui.components.AbstractWidget>();
        if (open != null) for (var c : open.children()) found(c, on);
        var spots = new LinkedHashMap<int[], Boolean>();
        boolean list = false;
        for (var w : on) {
            if (w instanceof net.minecraft.client.gui.components.AbstractSelectionList || w instanceof net.minecraft.client.gui.components.AbstractScrollWidget) { list = true; continue; }
            spots.put(new int[] { w.getX() + w.getWidth() / 2, w.getY() + w.getHeight() / 2 }, stays(w));
        }
        int n = 0;
        for (var s : spots.entrySet()) {
            int[] p = s.getKey();
            keep(base.but("mouse over the " + ++n + ". thing on it").at(p[0], p[1]));
            if (s.getValue()) { var a = base.but("its " + n + ". thing pressed").at(p[0], p[1]); a.done.add(new int[] { 0, p[0], p[1], 0 }); keep(a); }
        }
        if (list) for (int by : new int[] { -3, -100 }) { var a = base.but("rolled down by " + -by); a.done.add(new int[] { 1, W / 2, H / 2, by }); keep(a); }
    }

    static ClientboundLoginPacket joined(boolean hardcore, net.minecraft.world.level.GameType mode) {
        return new ClientboundLoginPacket(ME, hardcore, Set.of(net.minecraft.world.level.Level.OVERWORLD), 20, 8, 8, false, true, false,
            new CommonPlayerSpawnInfo(Stage.access.registryOrThrow(Registries.DIMENSION_TYPE).getHolderOrThrow(net.minecraft.world.level.dimension.BuiltinDimensionTypes.OVERWORLD), net.minecraft.world.level.Level.OVERWORLD, 0, mode, null, false, false, Optional.empty(), 0), false);
    }
    static final int ME = 1, STEED = 2;
    static ItemStack stack(String id, int n) { return new ItemStack(AskItems.item(id), n); }
    static ClientboundSetHealthPacket health(float h, int food, float full) { return new ClientboundSetHealthPacket(h, food, full); }
    static ClientboundUpdateMobEffectPacket effect(String id, int ticks, int level, boolean ambient) { return new ClientboundUpdateMobEffectPacket(ME, new MobEffectInstance(BuiltInRegistries.MOB_EFFECT.getHolder(ResourceLocation.withDefaultNamespace(id)).orElseThrow(), ticks, level, ambient, true, true), false); }
    static <T> ClientboundSetEntityDataPacket data(int who, Class<?> owner, String name, T value) { return new ClientboundSetEntityDataPacket(who, List.of(net.minecraft.network.syncher.SynchedEntityData.DataValue.create((net.minecraft.network.syncher.EntityDataAccessor<T>) Vanilla.get(null, owner, name), value))); }
    static ClientboundUpdateAttributesPacket attribute(int who, net.minecraft.core.Holder<net.minecraft.world.entity.ai.attributes.Attribute> what, double value) { var i = new net.minecraft.world.entity.ai.attributes.AttributeInstance(what, x -> {}); i.setBaseValue(value); return new ClientboundUpdateAttributesPacket(who, List.of(i)); }
    static Ask hud(String kind, net.minecraft.network.protocol.Packet<?>... told) { return new Ask(null, kind).tell(joined(false, net.minecraft.world.level.GameType.SURVIVAL)).tell(told); }
    static ClientboundContainerSetSlotPacket slot(int at, ItemStack s) { return new ClientboundContainerSetSlotPacket(-2, 0, at, s); }
    static net.minecraft.network.protocol.Packet<?> players(int n) {
        var entries = new ArrayList<ClientboundPlayerInfoUpdatePacket.Entry>();
        int[] slow = { 10, 200, 400, 700, 1200, -1 };
        for (int i = 0; i < n; i++) entries.add(new ClientboundPlayerInfoUpdatePacket.Entry(new UUID(1, i), new com.mojang.authlib.GameProfile(new UUID(1, i), "Player" + i), true, slow[i % 6], i % 7 == 3 ? net.minecraft.world.level.GameType.SPECTATOR : net.minecraft.world.level.GameType.SURVIVAL, i % 5 == 4 ? Component.literal("Named " + i).withStyle(net.minecraft.ChatFormatting.GOLD) : null, null));
        var p = Vanilla.blank(ClientboundPlayerInfoUpdatePacket.class);
        Vanilla.set(p, ClientboundPlayerInfoUpdatePacket.class, "actions", EnumSet.of(ClientboundPlayerInfoUpdatePacket.Action.ADD_PLAYER, ClientboundPlayerInfoUpdatePacket.Action.UPDATE_GAME_MODE, ClientboundPlayerInfoUpdatePacket.Action.UPDATE_LISTED, ClientboundPlayerInfoUpdatePacket.Action.UPDATE_LATENCY, ClientboundPlayerInfoUpdatePacket.Action.UPDATE_DISPLAY_NAME));
        Vanilla.set(p, ClientboundPlayerInfoUpdatePacket.class, "entries", entries);
        return p;
    }

    /** The HUD alone: each thing on it through the values it can take, by the packets that change it. */
    static void huds() throws Exception {
        for (var mode : net.minecraft.world.level.GameType.values()) keep(new Ask(null, mode.getName()).tell(joined(false, mode)));
        var styles = new LinkedHashMap<String, List<net.minecraft.network.protocol.Packet<?>>>();
        styles.put("", List.of()); styles.put("poisoned ", List.of(effect("poison", 400, 0, false))); styles.put("withered ", List.of(effect("wither", 400, 0, false))); styles.put("frozen ", List.of(data(ME, net.minecraft.world.entity.Entity.class, "DATA_TICKS_FROZEN", 140)));
        for (boolean hard : new boolean[] { false, true }) for (var s : styles.entrySet()) for (float h : new float[] { 20, 19, 13, 4, 1, 0.5f }) for (int extra : new int[] { 0, 3, 20 })
            keep(new Ask(null, (hard ? "hardcore " : "") + s.getKey() + "hearts at " + h + (extra > 0 ? " and " + extra + " golden" : "")).tell(joined(hard, net.minecraft.world.level.GameType.SURVIVAL)).tell(s.getValue().toArray(net.minecraft.network.protocol.Packet[]::new)).tell(data(ME, Player.class, "DATA_PLAYER_ABSORPTION_ID", (float) extra)).tell(health(h, 20, 5)));
        for (int most : new int[] { 2, 24, 40, 60, 100, 200 }) keep(hud("hearts with room for " + most, attribute(ME, net.minecraft.world.entity.ai.attributes.Attributes.MAX_HEALTH, most), health(most * 0.75f, 20, 5)));
        keep(hud("hearts healing", effect("regeneration", 400, 0, false), health(9, 20, 5)));
        for (int t = 1; t < 12; t += 3) keep(hud("hearts just hurt, " + t + " ticks ago", health(20, 20, 5), health(12, 20, 5)).after(t));
        for (int food = 0; food <= 20; food++) keep(hud("food at " + food, health(20, food, 5)));
        for (int food : new int[] { 3, 11, 20 }) keep(hud("food at " + food + " with hunger", effect("hunger", 400, 0, false), health(20, food, 5)));
        for (int t = 38; t < 44; t++) keep(hud("food shaking, tick " + t, health(20, 9, 0)).after(t));
        for (int armour = 1; armour <= 20; armour++) keep(hud("armour at " + armour, attribute(ME, net.minecraft.world.entity.ai.attributes.Attributes.ARMOR, armour)));
        for (int air : new int[] { 299, 270, 211, 210, 150, 31, 1, 0, -10 }) keep(hud("air at " + air, data(ME, net.minecraft.world.entity.Entity.class, "DATA_AIR_SUPPLY_ID", air)));
        for (float p : new float[] { 0, 0.01f, 0.5f, 0.99f }) for (int level : new int[] { 0, 1, 30, 1000 }) keep(hud("level " + level + " and " + p + " of the next", new ClientboundSetExperiencePacket(p, level * 10, level)));
        for (int s = 0; s < 9; s++) keep(hud("slot " + s + " held", new ClientboundSetCarriedItemPacket(s)));
        var items = List.of(stack("diamond_sword", 1), stack("stone", 64), stack("torch", 7), stack("bread", 16), stack("bow", 1), stack("oak_planks", 2), stack("ender_pearl", 1), stack("shield", 1), stack("golden_apple", 33));
        var bar = new ArrayList<net.minecraft.network.protocol.Packet<?>>(); for (int i = 0; i < 9; i++) bar.add(slot(i, items.get(i)));
        for (int s = 0; s < 9; s++) keep(hud("full bar, " + s + " held", bar.toArray(net.minecraft.network.protocol.Packet[]::new)).tell(new ClientboundSetCarriedItemPacket(s)));
        for (int t : new int[] { 1, 10, 35, 38, 45 }) keep(hud("name of what is held after " + t + " ticks", bar.toArray(net.minecraft.network.protocol.Packet[]::new)).after(t));
        for (var r : Rarity.values()) { ItemStack i = stack("stick", 1); i.set(DataComponents.RARITY, r); keep(hud("name of something " + r.getSerializedName(), slot(0, i)).after(5)); }
        ItemStack named = stack("stick", 1); named.set(DataComponents.CUSTOM_NAME, Component.literal("A stick with a name")); keep(hud("name given to it", slot(0, named)).after(5));
        for (float worn : new float[] { 0.02f, 0.2f, 0.5f, 0.8f, 0.99f }) { ItemStack i = stack("diamond_pickaxe", 1); i.setDamageValue((int) (worn * i.getMaxDamage())); keep(hud("worn by " + worn, slot(0, i))); }
        keep(hud("something in the other hand", slot(40, stack("shield", 1)))); keep(hud("many in the other hand", slot(40, stack("torch", 12))));
        for (int t : new int[] { 0, 5, 15, 19 }) keep(hud("cooling down for " + t + " ticks", slot(0, stack("ender_pearl", 4)), new ClientboundCooldownPacket(Items.ENDER_PEARL, 20)).after(t));
        for (var e : BuiltInRegistries.MOB_EFFECT.keySet()) keep(hud("effect " + e.getPath(), effect(e.getPath(), 1200, 0, false)));
        keep(hud("effects of both kinds", effect("speed", 1200, 1, false), effect("strength", 1200, 0, false), effect("haste", 1200, 0, true), effect("slowness", 1200, 0, false), effect("weakness", 1200, 0, false)));
        for (int left : new int[] { 199, 150, 95, 60, 30, 10 }) keep(hud("effect ending in " + left, effect("speed", left, 0, false)).after(0));
        for (var c : net.minecraft.world.BossEvent.BossBarColor.values()) for (var o : net.minecraft.world.BossEvent.BossBarOverlay.values()) keep(hud("boss bar " + c.getName() + " " + o.getName(), bossBar(c, o, 0.6f, 1)));
        for (float f : new float[] { 0, 0.01f, 0.5f, 1 }) keep(hud("boss bar at " + f, bossBar(net.minecraft.world.BossEvent.BossBarColor.PURPLE, net.minecraft.world.BossEvent.BossBarOverlay.PROGRESS, f, 1)));
        for (int n : new int[] { 2, 5, 9 }) { var a = hud(n + " boss bars"); for (int i = 0; i < n; i++) a.tell(bossBar(net.minecraft.world.BossEvent.BossBarColor.values()[i % 7], net.minecraft.world.BossEvent.BossBarOverlay.PROGRESS, 0.3f + i / 20f, i)); keep(a); }
        for (int t : new int[] { 0, 3, 7, 10, 40, 75, 82, 88 }) keep(hud("title after " + t + " ticks", new ClientboundSetTitlesAnimationPacket(10, 70, 20), new ClientboundSetSubtitleTextPacket(Component.literal("And what is under it")), new ClientboundSetTitleTextPacket(Component.literal("A title").withStyle(net.minecraft.ChatFormatting.GOLD))).after(t));
        for (int t : new int[] { 1, 30, 45, 55, 59 }) keep(hud("word over the bar after " + t + " ticks", new ClientboundSetActionBarTextPacket(Component.literal("Said over the bar"))).after(t));
        chat(); scores(); steeds(); worn();
    }
    static ClientboundBossEventPacket bossBar(net.minecraft.world.BossEvent.BossBarColor c, net.minecraft.world.BossEvent.BossBarOverlay o, float full, int n) {
        var b = new net.minecraft.world.BossEvent(new UUID(2, n), Component.literal("Boss " + n), c, o) {}; b.setProgress(full); return ClientboundBossEventPacket.createAddPacket(b);
    }
    static ClientboundSystemChatPacket said(Component c) { return new ClientboundSystemChatPacket(c, false); }
    static void chat() throws IOException {
        for (int n : new int[] { 1, 3, 10, 30 }) { var a = hud(n + " lines of chat"); for (int i = 0; i < n; i++) a.tell(said(Component.literal("Line " + i + " of what is said"))); keep(a); }
        for (int t : new int[] { 1, 150, 185, 195, 199 }) keep(hud("chat after " + t + " ticks", said(Component.literal("Something said a while ago"))).after(t));
        keep(hud("a long line of chat", said(Component.literal(WORDS.get(1) + " " + WORDS.get(1)))));
        for (var f : net.minecraft.ChatFormatting.values()) if (f != net.minecraft.ChatFormatting.OBFUSCATED) keep(hud("chat in " + f.getName(), said(Component.literal("Said in ").append(Component.literal("its own way").withStyle(f)))));
        String has; try (InputStream in = Vanilla.resources.open(ResourceLocation.withDefaultNamespace("font/include/default.json"))) { has = com.google.gson.JsonParser.parseString(new String(in.readAllBytes(), java.nio.charset.StandardCharsets.UTF_8)).toString(); }
        var every = new StringBuilder(); for (char c = 33; c < 256; c++) if (has.indexOf(c) >= 0) every.append(c);
        keep(hud("every letter", said(Component.literal(every.toString()))));
    }
    static void scores() {
        for (int n : new int[] { 1, 5, 15, 20 }) for (boolean blank : new boolean[] { false, true }) {
            var o = new net.minecraft.world.scores.Scoreboard().addObjective("points", net.minecraft.world.scores.criteria.ObjectiveCriteria.DUMMY, Component.literal("Points"), net.minecraft.world.scores.criteria.ObjectiveCriteria.RenderType.INTEGER, false, null);
            var a = hud(n + " scores" + (blank ? " without numbers" : ""), new ClientboundSetObjectivePacket(o, 0), new ClientboundSetDisplayObjectivePacket(net.minecraft.world.scores.DisplaySlot.SIDEBAR, o));
            for (int i = 0; i < n; i++) a.tell(new ClientboundSetScorePacket("Player" + i, "points", i * 7, Optional.empty(), blank ? Optional.of(net.minecraft.network.chat.numbers.BlankFormat.INSTANCE) : Optional.empty()));
            keep(a);
        }
        for (int n : new int[] { 1, 4, 19, 21, 45, 80 }) keep(hud(n + " in the list of players", players(n)).key(258));
        keep(hud("list of players with words over and under it", players(4), new ClientboundTabListPacket(Component.literal("Over it\nin two lines"), Component.literal("Under it"))).key(258));
        for (var kind : net.minecraft.world.scores.criteria.ObjectiveCriteria.RenderType.values()) {
            var o = new net.minecraft.world.scores.Scoreboard().addObjective("points", net.minecraft.world.scores.criteria.ObjectiveCriteria.DUMMY, Component.literal("Points"), kind, false, null);
            var a = hud("list of players with " + kind.getId(), players(5), new ClientboundSetObjectivePacket(o, 0), new ClientboundSetDisplayObjectivePacket(net.minecraft.world.scores.DisplaySlot.LIST, o));
            for (int i = 0; i < 5; i++) a.tell(new ClientboundSetScorePacket("Player" + i, "points", i * 9, Optional.empty(), Optional.empty()));
            keep(a.key(258));
        }
    }
    static net.minecraft.network.protocol.Packet<?>[] steed(net.minecraft.world.entity.EntityType<?> type, double most, float health) {
        var p = Vanilla.blank(ClientboundSetPassengersPacket.class);
        Vanilla.set(p, ClientboundSetPassengersPacket.class, "vehicle", STEED); Vanilla.set(p, ClientboundSetPassengersPacket.class, "passengers", new int[] { ME });
        return new net.minecraft.network.protocol.Packet<?>[] { new ClientboundAddEntityPacket(STEED, new UUID(3, 0), Stage.X, Stage.Y, Stage.Z, 0, 0, type, 0, net.minecraft.world.phys.Vec3.ZERO, 0), attribute(STEED, net.minecraft.world.entity.ai.attributes.Attributes.MAX_HEALTH, most), data(STEED, LivingEntity.class, "DATA_HEALTH_ID", health), p };
    }
    static void steeds() {
        for (double most : new double[] { 15, 20, 30, 53 }) for (float part : new float[] { 1, 0.5f, 0.05f }) keep(hud("on a horse with " + part + " of " + most, steed(net.minecraft.world.entity.EntityType.HORSE, most, (float) (most * part))));
        keep(hud("on a saddled horse", steed(net.minecraft.world.entity.EntityType.HORSE, 20, 20)).tell(data(STEED, net.minecraft.world.entity.animal.horse.AbstractHorse.class, "DATA_ID_FLAGS", (byte) 4)));
        for (var t : List.of(net.minecraft.world.entity.EntityType.PIG, net.minecraft.world.entity.EntityType.CAMEL, net.minecraft.world.entity.EntityType.STRIDER)) keep(hud("on a " + BuiltInRegistries.ENTITY_TYPE.getKey(t).getPath(), steed(t, 10, 7)));
        keep(hud("in a boat", new ClientboundAddEntityPacket(STEED, new UUID(3, 0), Stage.X, Stage.Y, Stage.Z, 0, 0, net.minecraft.world.entity.EntityType.BOAT, 0, net.minecraft.world.phys.Vec3.ZERO, 0), steed(net.minecraft.world.entity.EntityType.PIG, 1, 1)[3]));
    }
    static void worn() {
        keep(hud("through a pumpkin", slot(39, stack("carved_pumpkin", 1))));
        keep(hud("through a spyglass", slot(0, stack("spyglass", 1)), data(ME, LivingEntity.class, "DATA_LIVING_ENTITY_FLAGS", (byte) 1)));
        for (int cold : new int[] { 20, 70, 140 }) keep(hud("freezing for " + cold, data(ME, net.minecraft.world.entity.Entity.class, "DATA_TICKS_FROZEN", cold)));
    }

    /** What lies in a menu's slots, so that no two next to each other are alike. */
    static ItemStack lying(int i, net.minecraft.world.inventory.Slot in, List<ItemStack> before) {
        var usual = List.of(stack("stone", 64), stack("diamond_sword", 1), stack("bread", 5), stack("oak_planks", 32), stack("iron_ingot", 17), stack("paper", 3));
        for (int k = 0; k < 6; k++) if (in.mayPlace(usual.get((i + k) % 6))) return usual.get((i + k) % 6);
        for (Item other : BuiltInRegistries.ITEM) { var s = new ItemStack(other); if (in.mayPlace(s)) return s; }
        return before.isEmpty() ? usual.get(i % 6) : before.get(0); // what is made there, never put: like what it is made of
    }
    static void menus() throws Exception {
        for (var type : BuiltInRegistries.MENU) {
            String name = BuiltInRegistries.MENU.getKey(type).getPath();
            var base = new Ask(Told.class, name).tell(joined(false, net.minecraft.world.level.GameType.SURVIVAL), new ClientboundOpenScreenPacket(7, type, Component.literal("A title of its own")));
            if (type == net.minecraft.world.inventory.MenuType.MERCHANT) {
                var offers = new net.minecraft.world.item.trading.MerchantOffers();
                for (int i = 0; i < 9; i++) { var o = new net.minecraft.world.item.trading.MerchantOffer(new net.minecraft.world.item.trading.ItemCost(Items.EMERALD, 1 + i * 3), i % 3 == 1 ? Optional.of(new net.minecraft.world.item.trading.ItemCost(Items.BOOK, 2)) : Optional.empty(), stack(List.of("bread", "iron_axe", "arrow").get(i % 3), 1 + i), i == 4 ? 5 : 0, 5, 2, 0.05f); if (i == 2) o.setSpecialPriceDiff(-3); offers.add(o); }
                for (int level = 1; level <= 5; level++) keep(base.but("merchant at level " + level).tell(new ClientboundMerchantOffersPacket(7, offers, level, new int[] { 0, 5, 40, 100, 200, 260 }[level], true, true)));
                base.tell(new ClientboundMerchantOffersPacket(7, offers, 2, 40, true, true));
            }
            around(base);
            draw(base);
            var slots = seat.me.containerMenu.slots; int n = slots.size();
            var lying = new ArrayList<ItemStack>(); for (int i = 0; i < n; i++) lying.add(lying(i, slots.get(i), lying));
            var full = base.but(name + ", every slot full").tell(new ClientboundContainerSetContentPacket(7, 0, net.minecraft.core.NonNullList.of(ItemStack.EMPTY, lying.toArray(ItemStack[]::new)), ItemStack.EMPTY));
            keep(full);
            if (open instanceof net.minecraft.client.gui.screens.inventory.AbstractContainerScreen<?> s) {
                int left = (Integer) intOf(s, "leftPos"), top = (Integer) intOf(s, "topPos");
                for (int i : new int[] { 0, 1, n - 1 }) if (i < n) { var at = s.getMenu().slots.get(i); keep(full.but(name + ", mouse over slot " + i).at(left + at.x + 8, top + at.y + 8)); }
            }
            for (var d : DATA.getOrDefault(name, List.of())) { var a = base.but(name + " with " + Arrays.toString(d)); for (int i = 0; i + 1 < d.length; i += 2) a.tell(new ClientboundContainerSetDataPacket(7, d[i], d[i + 1])); keep(a); }
        }
        around(new Ask(Told.class, "horse").tell(joined(false, net.minecraft.world.level.GameType.SURVIVAL)).tell(steed(net.minecraft.world.entity.EntityType.HORSE, 20, 20)).tell(new ClientboundHorseScreenOpenPacket(7, 1, STEED)));
        around(new Ask(Told.class, "donkey with a chest").tell(joined(false, net.minecraft.world.level.GameType.SURVIVAL)).tell(steed(net.minecraft.world.entity.EntityType.DONKEY, 20, 20)).tell(data(STEED, net.minecraft.world.entity.animal.horse.AbstractChestedHorse.class, "DATA_ID_CHEST", true), new ClientboundHorseScreenOpenPacket(7, 5, STEED)));
        for (boolean hard : new boolean[] { false, true }) around(new Ask(Told.class, hard ? "dead for good" : "dead").tell(joined(hard, net.minecraft.world.level.GameType.SURVIVAL), new ClientboundPlayerCombatKillPacket(ME, Component.literal("TruthRecorder fell from a high place"))));
        for (String wood : List.of("oak", "cherry", "crimson")) for (String kind : List.of("_sign", "_hanging_sign")) {
            var block = BuiltInRegistries.BLOCK.get(ResourceLocation.withDefaultNamespace(wood + kind)).defaultBlockState();
            around(new Ask(Told.class, wood + kind + " to write on").tell(joined(false, net.minecraft.world.level.GameType.SURVIVAL), new ClientboundPlayerPositionPacket(Stage.X, Stage.Y, Stage.Z + 2, 0, 0, Set.of(), 1), new ClientboundBlockUpdatePacket(Stage.AT, block), new ClientboundOpenSignEditorPacket(Stage.AT, true)));
        }
    }
    /** The numbers a server sends an open menu: how far a fire has burnt, what is chosen, what it costs. */
    static final Map<String, List<int[]>> DATA = new HashMap<>();
    static {
        for (String f : List.of("furnace", "blast_furnace", "smoker")) DATA.put(f, List.of(new int[] { 0, 200, 1, 200, 2, 0, 3, 200 }, new int[] { 0, 100, 1, 200, 2, 100, 3, 200 }, new int[] { 0, 3, 1, 200, 2, 199, 3, 200 }));
        DATA.put("brewing_stand", List.of(new int[] { 0, 0, 1, 20 }, new int[] { 0, 390, 1, 20 }, new int[] { 0, 200, 1, 10 }, new int[] { 0, 5, 1, 1 }));
        DATA.put("enchantment", List.of(new int[] { 0, 3, 1, 9, 2, 30, 3, 77, 4, 5, 5, 6, 6, 7, 7, 1, 8, 2, 9, 3 }));
        DATA.put("beacon", List.of(new int[] { 0, 0 }, new int[] { 0, 1 }, new int[] { 0, 2 }, new int[] { 0, 3 }, new int[] { 0, 4 }, new int[] { 0, 4, 1, 1, 2, 1 }, new int[] { 0, 4, 1, 1, 2, 10 }));
        DATA.put("anvil", List.of(new int[] { 0, 5 }, new int[] { 0, 40 }));
        DATA.put("crafter_3x3", List.of(new int[] { 0, 1, 4, 1 }, new int[] { 9, 1 }));
        DATA.put("stonecutter", List.of()); DATA.put("lectern", List.of(new int[] { 0, 1 }));
    }
    static Object intOf(Object of, String name) { return Vanilla.UNSAFE.getInt(of, Vanilla.UNSAFE.objectFieldOffset(Vanilla.field(of.getClass(), name))); }

    /** Every other screen: as it is with no world open, and as it is in one, with either answer to each yes or no it is handed. */
    static void screens() throws Exception {
        for (var c : all()) {
            boolean had = false;
            for (boolean world : new boolean[] { false, true }) {
                var a = new Ask(c, world ? "in a world" : "with no world open");
                if (world) a.tell(joined(false, creative(c) ? net.minecraft.world.level.GameType.CREATIVE : net.minecraft.world.level.GameType.SURVIVAL));
                if (c.getSimpleName().equals("GameModeSwitcherScreen")) a.key(292);
                if (!had) { int before = asks.size(); around(a); had = asks.size() > before; } else keep(a);
                for (int answers = 1; had && answers < 1 << Math.min(2, a.yes.size()); answers++) { var b = a.but((world ? "in a world" : "with no world open") + ", answered " + answers); b.answers = answers; keep(b); }
            }
            String name = c.getName().replaceAll(".*\\.", "");
            if (asks.stream().anyMatch(a -> a.shown.equals(name))) not.keySet().removeIf(k -> k.startsWith(name + ": ") && (k.endsWith("with no world open") || k.endsWith("in a world"))); // a menu has no other place
            else System.out.println("  never drawn: " + name);
        }
    }
    private static boolean creative(Class<?> c) { return c.getSimpleName().startsWith("Creative") || c.getSimpleName().endsWith("BlockEditScreen") || c.getSimpleName().startsWith("GameModeS"); }

    public static void main(String[] args) throws Exception {
        Vanilla.start(); Stage.start(); start();
        Path to = Path.of(args[0]);
        huds(); menus(); screens();
        var said = new ByteArrayOutputStream(); var o = new DataOutputStream(said);
        o.writeShort(textures.size()); for (String t : textures.keySet()) o.writeUTF(t);
        o.writeShort(whos.size()); for (String w : whos.keySet()) o.writeUTF(w);
        // Only what a kept question drew: one left out may have drawn something new each time.
        var every = List.copyOf(quads.keySet()); var used = new LinkedHashMap<Integer, Integer>();
        for (Ask a : asks) for (int q : a.quads) used.putIfAbsent(q, used.size());
        o.writeInt(used.size()); for (int q : used.keySet()) o.write(every.get(q).array());
        o.writeInt(asks.size());
        for (Ask a : asks) { o.writeUTF(a.shown); o.writeUTF(a.kind); o.writeInt(a.quads.size()); for (int q : a.quads) o.writeInt(used.get(q)); }
        AskEntities.write(to.resolve("ui.said.gz"), said);
        var asked = new ByteArrayOutputStream(); o = new DataOutputStream(asked);
        o.writeInt(asks.size());
        for (Ask a : asks) {
            o.writeUTF(a.type == Told.class ? "" : a.screen); o.writeUTF(a.kind);
            o.writeShort(a.told.size()); for (byte[] p : a.told) { o.writeInt(p.length); o.write(p); }
            o.writeByte(a.words.size()); for (String w : a.words) o.writeUTF(w);
            o.writeByte(a.yes.size()); for (int y : a.yes) o.writeByte(y);
            o.writeByte(a.done.size()); for (int[] d : a.done) { o.writeByte(d[0]); for (int i = 1; i < 4; i++) o.writeShort(d[i]); }
            o.writeInt(a.ticks); o.writeShort(a.x); o.writeShort(a.y); o.writeShort(a.held);
        }
        AskEntities.write(to.resolve("ui.asked.gz"), asked);
        System.out.println("screens and HUD: " + asks.size() + " states, " + asks.stream().mapToInt(a -> a.quads.size()).sum() + " rectangles, " + used.size() + " of them different");
        not.forEach((k, v) -> System.out.println("  not asked: " + k + ": " + v));
        System.exit(0); // vanilla leaves threads waiting for a server nobody calls
    }
}
