import net.minecraft.client.sounds.*;
import com.mojang.authlib.GameProfile;
import com.mojang.blaze3d.vertex.PoseStack;
import com.mojang.blaze3d.vertex.VertexConsumer;
import com.mojang.blaze3d.vertex.VertexFormat;
import com.mojang.datafixers.util.Pair;
import io.netty.buffer.ByteBuf;
import io.netty.buffer.Unpooled;
import java.io.*;
import java.nio.file.*;
import java.util.*;
import java.util.function.Consumer;
import java.util.zip.GZIPOutputStream;
import net.minecraft.client.multiplayer.*;
import net.minecraft.client.player.RemotePlayer;
import net.minecraft.client.renderer.*;
import net.minecraft.client.renderer.block.BlockRenderDispatcher;
import net.minecraft.client.renderer.blockentity.BlockEntityRenderDispatcher;
import net.minecraft.client.renderer.entity.EntityRenderDispatcher;
import net.minecraft.client.renderer.entity.ItemRenderer;
import net.minecraft.client.renderer.entity.NoopRenderer;
import net.minecraft.client.renderer.texture.TextureAtlas;
import net.minecraft.client.renderer.texture.TextureAtlasSprite;
import net.minecraft.client.resources.model.AtlasSet;
import net.minecraft.client.resources.model.ModelManager;
import net.minecraft.core.*;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.particles.ParticleOptions;
import net.minecraft.core.registries.*;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.game.*;
import net.minecraft.network.syncher.*;
import net.minecraft.resources.*;
import net.minecraft.server.level.ServerEntity;
import net.minecraft.server.packs.PackType;
import net.minecraft.server.packs.repository.ServerPacksSource;
import net.minecraft.server.packs.resources.MultiPackResourceManager;
import net.minecraft.sounds.*;
import net.minecraft.world.Difficulty;
import net.minecraft.world.entity.*;
import net.minecraft.world.entity.decoration.*;
import net.minecraft.world.entity.item.*;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.item.*;
import net.minecraft.world.item.component.DyedItemColor;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.LightLayer;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.dimension.BuiltinDimensionTypes;
import net.minecraft.world.level.dimension.DimensionType;
import net.minecraft.world.level.material.*;
import net.minecraft.util.profiling.InactiveProfiler;

/** What a place itself sounds like: the air of its biome, its water and its music, tick by tick. The player is vanilla's own, with the handlers it makes for itself. */
final class Heard {
    private static final Class<?> MC = net.minecraft.client.Minecraft.class;
    /** So long in one place, seen by one light, in one mood of the game. `column`: 0 none, 1 rising, 2 sinking. */
    record Part(int ticks, String biome, int sky, int torch, boolean under, int column, boolean creative, boolean boss, double x, double y, double z) {
        Part(int ticks, String biome) { this(ticks, biome, 0, 0, false, 0, false, false, 8.5, 65, 8.5); }
        Part lit(int sky, int torch) { return new Part(ticks, biome, sky, torch, under, column, creative, boss, x, y, z); }
        Part wet() { return new Part(ticks, biome, sky, torch, true, column, creative, boss, x, y, z); }
        Part in(int column) { return new Part(ticks, biome, sky, torch, under, column, creative, boss, x, y, z); }
        Part free() { return new Part(ticks, biome, sky, torch, under, column, true, boss, x, y, z); }
        Part fight() { return new Part(ticks, biome, sky, torch, under, column, creative, true, x, y, z); }
        Part at(double x, double y, double z) { return new Part(ticks, biome, sky, torch, under, column, creative, boss, x, y, z); }
        /** 0 the overworld, 1 the Nether, 2 the End: where the game puts the biome; "" is the title screen. */
        int place() { return NETHER.contains(biome) ? 1 : biome.startsWith("end_") || biome.endsWith("_end") || biome.startsWith("small_end") ? 2 : 0; }
    }
    /** `song`: how many ticks a piece of music lasts. */
    record Case(String thing, boolean spectator, int song, List<Part> parts) {}
    static final List<String> NETHER = List.of("nether_wastes", "crimson_forest", "warped_forest", "soul_sand_valley", "basalt_deltas");
    static final List<Case> cases = new ArrayList<>();
    static void ask(String thing, int song, Part... parts) { cases.add(new Case(thing, false, song, List.of(parts))); }

    static void questions() {
        World.biomeId("plains"); // reads the list of them
        for (var b : World.biomes) {
            String at = b.key().location().getPath();
            ask("a day in " + at, 900, new Part(13_000, at), new Part(400, at).wet(), new Part(200, at).lit(15, 0));
        }
        for (String a : NETHER) for (String b : NETHER) if (!a.equals(b))
            ask("from " + a + " to " + b, 900, new Part(60, a), new Part(10, b), new Part(10, a), new Part(60, b), new Part(25, a), new Part(200, b), new Part(3, a), new Part(3, b), new Part(3, a), new Part(120, b));
        for (String a : NETHER) ask("from " + a + " to plains", 900, new Part(100, a), new Part(15, "plains"), new Part(15, a), new Part(100, "plains"));
        for (boolean ghost : new boolean[] { false, true }) {
            String who = ghost ? ", as a spectator" : "";
            cases.add(new Case("in and out of water" + who, ghost, 900, List.of(new Part(20, "ocean").lit(15, 0), new Part(30, "ocean").lit(15, 0).wet(), new Part(5, "ocean").lit(15, 0), new Part(30, "ocean").lit(15, 0).wet(), new Part(60, "ocean").lit(15, 0), new Part(6000, "ocean").lit(15, 0).wet(), new Part(60, "ocean").lit(15, 0))));
            cases.add(new Case("under water from the start" + who, ghost, 900, List.of(new Part(50, "river").wet(), new Part(50, "river"))));
            for (int c : new int[] { 1, 2 }) {
                String column = c == 1 ? "a rising column" : "a sinking column";
                cases.add(new Case("in and out of " + column + who, ghost, 900, List.of(new Part(5, "ocean"), new Part(5, "ocean").in(c), new Part(2, "ocean"), new Part(5, "ocean").in(c).wet(), new Part(5, "ocean").in(3 - c), new Part(5, "ocean"))));
                cases.add(new Case("in " + column + " from the start" + who, ghost, 900, List.of(new Part(5, "ocean").in(c), new Part(5, "ocean"), new Part(5, "ocean").in(c))));
            }
        }
        for (int sky = 0; sky < 16; sky += 3) for (int torch = 0; torch < 16; torch += 3)
            ask("in the dark, then under light " + sky + " from the sky and " + torch + " of its own", 900, new Part(4000, "plains"), new Part(300, "plains").lit(sky, torch).at(-20.3, 11.7, 40.1), new Part(9000, "plains").at(-20.3, 11.7, 40.1));
        ask("on the title screen", 700, new Part(9000, ""));
        ask("on the credits screen", 700, new Part(1000, "credits"));
        for (int song : new int[] { 400, 5000 }) {
            String of = ", songs of " + song + " ticks";
            ask("building in peace" + of, song, new Part(30_000, "plains").free(), new Part(30_000, "deep_dark").free(), new Part(5000, "nether_wastes").free(), new Part(20_000, "plains"));
            ask("to the End and back" + of, song, new Part(3000, "plains"), new Part(15_000, "the_end"), new Part(700, "the_end").fight(), new Part(9000, "the_end"), new Part(4000, "end_highlands").free(), new Part(30_000, "plains"));
            ask("through the Nether" + of, song, new Part(500, "plains"), new Part(20_000, "nether_wastes"), new Part(3000, "crimson_forest"), new Part(20_000, "soul_sand_valley"), new Part(20_000, "basalt_deltas"), new Part(20_000, "warped_forest"));
            ask("a dive" + of, song, new Part(200, "ocean"), new Part(30_000, "ocean").wet(), new Part(30_000, "ocean"), new Part(20_000, "swamp").wet(), new Part(9000, "river").wet().free());
            ask("music that goes on under water" + of, song, new Part(30_000, "deep_ocean").wet(), new Part(3000, "deep_ocean"), new Part(3000, "desert"), new Part(9000, "jungle"));
        }
    }

    // ---- what vanilla is run with ----
    static final List<Object[]> events = new ArrayList<>(); // tick, kind, and what
    static final List<net.minecraft.client.resources.sounds.TickableSoundInstance> loops = new ArrayList<>();
    static net.minecraft.client.resources.sounds.SoundInstance song;
    static int tick, since, lasts;
    static float eyes; // how high over its feet the player's are
    /** What it was made with: asking it would want the sound file it has not been given. */
    static float number(Object sound, String name) { return Vanilla.UNSAFE.getFloat(sound, Vanilla.UNSAFE.objectFieldOffset(Vanilla.field(net.minecraft.client.resources.sounds.AbstractSoundInstance.class, name))); }
    static final class Ears extends net.minecraft.client.sounds.SoundManager {
        Ears() { super(null); }
        @Override public void play(net.minecraft.client.resources.sounds.SoundInstance s) {
            if (s.getSource() == SoundSource.MUSIC) { song = s; since = tick; events.add(new Object[] { tick, 2, s.getLocation().getPath() }); return; }
            if (s instanceof net.minecraft.client.resources.sounds.TickableSoundInstance t && !(s instanceof net.minecraft.client.resources.sounds.UnderwaterAmbientSoundInstances.SubSound)) { loops.add(t); return; }
            events.add(new Object[] { tick, 0, s.getLocation().getPath(), s.getSource().ordinal(), s.isRelative(), s.getX(), s.getY(), s.getZ(), number(s, "volume"), number(s, "pitch") });
        }
        @Override public void stop(net.minecraft.client.resources.sounds.SoundInstance s) { if (s == song) song = null; events.add(new Object[] { tick, 1, s.getLocation().getPath() }); }
        @Override public boolean isActive(net.minecraft.client.resources.sounds.SoundInstance s) { return s == song && tick - since < lasts; }
    }
    static final class Hearer extends net.minecraft.client.player.LocalPlayer {
        boolean spectator;
        Hearer(Stage level) { super(Vanilla.minecraft, level, Stage.connection, new net.minecraft.stats.StatsCounter(), new net.minecraft.client.ClientRecipeBook(), false, false); }
        @Override public boolean isSpectator() { return spectator; }
    }
    static Holder<net.minecraft.world.level.biome.Biome> biome;

    static void run(Stage level, Case c, long seed) {
        var mc = Vanilla.minecraft;
        events.clear(); loops.clear(); song = null; tick = 0; lasts = c.song;
        var music = new net.minecraft.client.sounds.MusicManager(mc);
        Vanilla.set(music, net.minecraft.client.sounds.MusicManager.class, "random", net.minecraft.util.RandomSource.create(seed + 1));
        Vanilla.set(mc, MC, "musicManager", music);
        var boss = new net.minecraft.client.gui.components.BossHealthOverlay(mc);
        Vanilla.set(mc.gui, net.minecraft.client.gui.Gui.class, "bossOverlay", boss);
        var me = new Hearer(level); me.spectator = c.spectator; eyes = me.getEyeHeight();
        level.random.setSeed(seed);
        var handlers = (List<net.minecraft.client.resources.sounds.AmbientSoundHandler>) Vanilla.get(me, net.minecraft.client.player.LocalPlayer.class, "ambientSoundHandlers");
        var wet = (Set<Object>) Vanilla.get(me, Entity.class, "fluidOnEyes");
        String before = "{}";
        for (Part p : c.parts) {
            boolean credits = p.biome.equals("credits");
            boolean title = p.biome.isEmpty() || credits;
            Vanilla.set(mc, MC, "screen", credits ? Vanilla.blank(net.minecraft.client.gui.screens.WinScreen.class) : null);
            Vanilla.set(mc, MC, "player", title ? null : me);
            if (!title) biome = Stage.access.registryOrThrow(Registries.BIOME).getHolderOrThrow(World.biomes.get(World.biomeId(p.biome)).key());
            Vanilla.set(level, net.minecraft.world.level.Level.class, "dimension", List.of(Level.OVERWORLD, Level.NETHER, Level.END).get(p.place()));
            Stage.open = p.sky; Stage.torch = p.torch;
            level.everywhere = p.column == 0 ? Blocks.AIR.defaultBlockState() : Blocks.BUBBLE_COLUMN.defaultBlockState().setValue(net.minecraft.world.level.block.BubbleColumnBlock.DRAG_DOWN, p.column == 2);
            wet.clear(); if (p.under) wet.add(net.minecraft.tags.FluidTags.WATER);
            me.getAbilities().instabuild = me.getAbilities().mayfly = p.creative;
            boss.reset();
            if (p.boss) { var event = new net.minecraft.server.level.ServerBossEvent(net.minecraft.network.chat.Component.literal("a dragon"), net.minecraft.world.BossEvent.BossBarColor.PINK, net.minecraft.world.BossEvent.BossBarOverlay.PROGRESS); event.setPlayBossMusic(true); boss.update(net.minecraft.network.protocol.game.ClientboundBossEventPacket.createAddPacket(event)); }
            me.setPos(p.x, p.y, p.z);
            for (int t = 0; t < p.ticks; t++, tick++) {
                if (!title) {
                    level.fallen = new ArrayList<>();
                    Vanilla.call(net.minecraft.client.player.LocalPlayer.class, me, "updateIsUnderwater");
                    for (var h : handlers) h.tick();
                    int first = 0; for (Object[] e : events) if ((Integer) e[0] < tick) first++;
                    for (Object[] f : level.fallen) events.add(first++, new Object[] { tick, 0, ((SoundEvent) f[0]).getLocation().getPath(), ((SoundSource) f[6]).ordinal(), false, f[1], f[2], f[3], f[4], f[5] });
                }
                music.tick();
                var now = new TreeMap<String, List<Float>>();
                for (var l : List.copyOf(loops)) {
                    l.tick();
                    if (l.isStopped()) { loops.remove(l); continue; }
                    float loud = number(l, "volume");
                    if (loud > 0) now.computeIfAbsent(l.getLocation().getPath(), k -> new ArrayList<>()).add(loud);
                }
                now.values().forEach(Collections::sort);
                if (!now.toString().equals(before)) { events.add(new Object[] { tick, 3, now }); before = now.toString(); }
            }
        }
        level.fallen = null;
    }

    public static void main(String[] args) throws Exception {
        Vanilla.start();
        Stage level = Stage.start();
        var mc = Vanilla.minecraft;
        Vanilla.set(mc, MC, "soundManager", Vanilla.blank(Ears.class));
        Vanilla.set(Stage.connection, ClientPacketListener.class, "localGameProfile", new com.mojang.authlib.GameProfile(new UUID(0, 1), "Someone"));
        Vanilla.set(mc, MC, "gui", Vanilla.blank(net.minecraft.client.gui.Gui.class));
        Vanilla.set(level, net.minecraft.world.level.Level.class, "biomeManager", new net.minecraft.world.level.biome.BiomeManager((x, y, z) -> biome, 0));
        Vanilla.bindTags(Stage.access.registryOrThrow(Registries.BIOME)); // which biomes play underwater music
        questions();
        var asked = new ByteArrayOutputStream(); var q = new DataOutputStream(asked);
        var said = new ByteArrayOutputStream(); var o = new DataOutputStream(said);
        q.writeInt(cases.size()); o.writeInt(cases.size());
        int n = 0, all = 0;
        for (Case c : cases) {
            long seed = 1000 + n++;
            run(level, c, seed);
            q.writeInt((int) seed); q.writeByte(c.spectator ? 1 : 0); q.writeInt(c.song); q.writeByte(c.parts.size());
            for (Part p : c.parts) {
                q.writeInt(p.ticks); q.writeByte(p.biome.equals("credits") ? 254 : p.biome.isEmpty() ? 255 : World.biomeId(p.biome)); q.writeByte(p.place()); q.writeByte(p.sky << 4 | p.torch);
                q.writeByte((p.under ? 1 : 0) | (p.creative ? 2 : 0) | (p.boss ? 4 : 0) | p.column << 4);
                for (double d : new double[] { p.x, p.y, p.z, p.y + eyes }) { long l = Double.doubleToLongBits(d); q.writeInt((int) (l >>> 32)); q.writeInt((int) l); }
            }
            o.writeUTF(c.thing); o.writeInt(events.size());
            for (Object[] e : events) {
                o.writeInt((Integer) e[0]); o.writeByte((Integer) e[1]);
                if (e[2] instanceof Map<?, ?> now) {
                    int k = 0; for (var l : now.values()) k += ((List<?>) l).size();
                    o.writeByte(k);
                    for (var l : now.entrySet()) for (Object loud : (List<?>) l.getValue()) { o.writeUTF((String) l.getKey()); o.writeFloat((Float) loud); }
                    continue;
                }
                o.writeUTF((String) e[2]);
                if ((Integer) e[1] == 0) { o.writeByte((Integer) e[3]); o.writeBoolean((Boolean) e[4]); for (int i = 5; i < 8; i++) o.writeDouble(((Number) e[i]).doubleValue()); o.writeFloat((Float) e[8]); o.writeFloat((Float) e[9]); }
            }
            all += events.size();
        }
        AskEntities.write(Path.of(args[0]).resolve("sounds.asked.gz"), asked); AskEntities.write(Path.of(args[0]).resolve("sounds.said.gz"), said);
        System.out.println("sound cases " + cases.size() + ", things heard " + all + ", raw " + said.size());
        System.exit(0);
    }
}
