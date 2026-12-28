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

/** What is heard of every block there is, as it breaks, is placed, dug, walked on, fallen on and simply stands there, and of every level event a server can send. Where luck has a say it is asked many times, and how often, how loud, how high and where from are told as a mean and a spread. */
final class Noises {
    static final int EVENT = 0, STANDS = 1, WALKED = 2, FALLEN = 3, PLACED = 4, DUG = 5, THROUGH = 6;
    static Stage stage;
    static Heard.Hearer me;
    static final List<Object[]> heard = new ArrayList<>(); // name, source, kept to the ears, loud, high, x, y, z
    static DataOutputStream asked, said;
    static int cases, sounds;

    static final class Ears extends net.minecraft.client.sounds.SoundManager {
        Ears() { super(null); }
        @Override public void play(net.minecraft.client.resources.sounds.SoundInstance s) { heard.add(new Object[] { s.getLocation().getPath(), s.getSource().ordinal(), s.isRelative(), Heard.number(s, "volume"), Heard.number(s, "pitch"), s.getX(), s.getY(), s.getZ() }); }
        @Override public void stop(net.minecraft.client.resources.sounds.SoundInstance s) {}
    }
    /** Nothing is seen here, so nothing is made to be seen. */
    static final class Unseen extends net.minecraft.client.particle.ParticleEngine {
        static int thrown;
        Unseen() { super(null, null); }
        @Override public net.minecraft.client.particle.Particle createParticle(ParticleOptions o, double a, double b, double c, double d, double e, double f) { thrown++; return null; }
        @Override public void destroy(BlockPos p, BlockState s) { thrown++; }
    }
    static final class Bare extends net.minecraft.client.gui.Gui { Bare() { super(null); } @Override public void setNowPlaying(net.minecraft.network.chat.Component song) {} }
    /** What the level itself was told to play since the last time. */
    static void take() {
        for (Object[] f : stage.fallen) if (f[0] instanceof SoundEvent e) heard.add(new Object[] { e.getLocation().getPath(), ((SoundSource) f[6]).ordinal(), false, f[4], f[5], f[1], f[2], f[3] });
        stage.fallen.clear();
    }
    static void put(BlockPos p, BlockState s) { stage.setBlock(p, s, 2 | 16); }

    interface Once { void run() throws Exception; }
    /** Tries it so many times and writes down the question and what was heard. */
    static void ask(int kind, String thing, String what, int number, int data, BlockState at, BlockState under, int tries, Once once) throws Exception {
        put(Stage.AT, at); put(Stage.UNDER, under);
        heard.clear(); stage.fallen = new ArrayList<>();
        stage.random.setSeed(cases + 1);
        for (int i = 0; i < tries; i++) { once.run(); take(); }
        asked.writeByte(kind); asked.writeInt(number); asked.writeInt(data); asked.writeShort(id(at)); asked.writeShort(id(under)); asked.writeInt(tries);
        said.writeUTF(thing); said.writeUTF(what); said.writeByte(kind); said.writeInt(tries);
        var by = new TreeMap<String, List<Object[]>>();
        for (Object[] h : heard) by.computeIfAbsent(h[0] + "|" + h[1] + "|" + ((Boolean) h[2] ? 1 : 0), k -> new ArrayList<>()).add(h);
        said.writeByte(by.size());
        for (var e : by.entrySet()) {
            said.writeUTF(e.getKey()); said.writeInt(e.getValue().size());
            for (int k = 3; k < 8; k++) {
                double sum = 0, square = 0, off = k < 5 ? 0 : k == 5 ? Stage.AT.getX() : k == 6 ? Stage.AT.getY() : Stage.AT.getZ();
                if (e.getKey().endsWith("|1")) off = 0;
                for (Object[] h : e.getValue()) { double v = ((Number) h[k]).doubleValue() - off; sum += v; square += v * v; }
                int n = e.getValue().size(); double mean = sum / n;
                said.writeFloat((float) mean); said.writeFloat((float) Math.sqrt(Math.max(0, square / n - mean * mean)));
            }
            sounds++;
        }
        cases++;
    }
    static int id(BlockState s) { return net.minecraft.world.level.block.Block.getId(s); }
    static String name(net.minecraft.world.level.block.Block b) { return BuiltInRegistries.BLOCK.getKey(b).getPath(); }
    static String told(BlockState s) { return s.toString().replaceAll("Block\\{minecraft:[a-z_0-9]+\\}", ""); }

    public static void main(String[] args) throws Exception {
        Vanilla.start();
        stage = Stage.start();
        var mc = Vanilla.minecraft;
        Class<?> MC = net.minecraft.client.Minecraft.class;
        Vanilla.set(mc, MC, "soundManager", Vanilla.blank(Ears.class));
        Vanilla.set(mc, MC, "gui", Vanilla.blank(Bare.class));
        Vanilla.set(Stage.connection, ClientPacketListener.class, "localGameProfile", new com.mojang.authlib.GameProfile(new UUID(0, 1), "Someone"));
        var store = Vanilla.get(stage.getChunkSource(), ClientChunkCache.class, "storage");
        var held = (java.util.concurrent.atomic.AtomicReferenceArray<net.minecraft.world.level.chunk.LevelChunk>) Vanilla.get(store, store.getClass(), "chunks");
        for (int cz = -1; cz < 2; cz++) for (int cx = -1; cx < 2; cx++) held.set((Integer) Vanilla.call(store.getClass(), store, "getIndex", cx, cz), new net.minecraft.world.level.chunk.LevelChunk(stage, new net.minecraft.world.level.ChunkPos(cx, cz)));
        stage.real = true; stage.broken = new ArrayList<>();
        me = new Heard.Hearer(stage);
        Vanilla.set(mc, MC, "player", me);
        var renderer = Vanilla.blank(LevelRenderer.class);
        Vanilla.set(renderer, LevelRenderer.class, "minecraft", mc); Vanilla.set(renderer, LevelRenderer.class, "level", stage); Vanilla.set(renderer, LevelRenderer.class, "playingJukeboxSongs", new HashMap<>());
        var game = Vanilla.blank(GameRenderer.class);
        var camera = new net.minecraft.client.Camera(); Vanilla.set(camera, net.minecraft.client.Camera.class, "position", new net.minecraft.world.phys.Vec3(3.5, 70.62, 20.25));
        Vanilla.UNSAFE.putBoolean(camera, Vanilla.UNSAFE.objectFieldOffset(Vanilla.field(net.minecraft.client.Camera.class, "initialized")), true);
        Vanilla.set(game, GameRenderer.class, "mainCamera", camera); Vanilla.set(mc, MC, "gameRenderer", game);
        Vanilla.set(mc, MC, "particleEngine", Vanilla.blank(Unseen.class));
        var asks = new ByteArrayOutputStream(); asked = new DataOutputStream(asks);
        var says = new ByteArrayOutputStream(); said = new DataOutputStream(says);
        BlockState air = Blocks.AIR.defaultBlockState(), stone = Blocks.STONE.defaultBlockState();

        // Every level event: `ClientPacketListener.handleLevelEvent`. Each number is tried with everything it might be told; what neither sounds nor shows is no event.
        var data = new TreeSet<Integer>(List.of(-1, 0, 1, 2, 3, 5, 10, 63, 64, 65, 100, 128, 200, 448, 1000));
        for (int event = 1000; event < 3100; event++) {
            boolean everywhere = event == 1023 || event == 1028 || event == 1038;
            int number = event;
            var all = new TreeSet<>(data);
            if (event == 1010) for (int i = 0; i < Stage.access.registryOrThrow(Registries.JUKEBOX_SONG).size(); i++) all.add(i);
            for (int d : all) {
                if ((event == 2001 || event == 3008) && d != 0) continue; // the blocks come below
                Once once = () -> { if (everywhere) renderer.globalLevelEvent(number, Stage.AT, d); else renderer.levelEvent(number, Stage.AT, d); };
                heard.clear(); stage.fallen = new ArrayList<>(); put(Stage.AT, air);
                Unseen.thrown = 0;
                try { for (int i = 0; i < 40; i++) once.run(); } catch (IndexOutOfBoundsException t) { continue; } // no server says that: vanilla has no answer
                if (stage.fallen.isEmpty() && heard.isEmpty() && Unseen.thrown == 0) continue;
                ask(EVENT, "level event " + event, "with " + d, event, d, air, stone, 400, once);
            }
        }
        for (int number : new int[] { 1010, 1011 }) ask(EVENT, "level event " + number, "with nothing playing", number, -1, air, stone, 1, () -> renderer.levelEvent(number, Stage.AT, -1));
        for (boolean wet : new boolean[] { false, true }) ask(EVENT, "level event 3007", wet ? "from a shrieker under water" : "from a shrieker", 3007, 0, Blocks.SCULK_SHRIEKER.defaultBlockState().setValue(net.minecraft.world.level.block.state.properties.BlockStateProperties.WATERLOGGED, wet), stone, 400, () -> renderer.levelEvent(3007, Stage.AT, 0));

        for (var b : BuiltInRegistries.BLOCK) {
            BlockState plain = b.defaultBlockState();
            if (plain.isAir()) continue;
            String name = name(b);
            ask(EVENT, name, "broken", 2001, id(plain), plain, stone, 1, () -> renderer.levelEvent(2001, Stage.AT, id(plain)));
            ask(EVENT, name, "brushed away", 3008, id(plain), plain, stone, 1, () -> renderer.levelEvent(3008, Stage.AT, id(plain)));
            // `BlockItem.place` and `MultiPlayerGameMode.continueDestroyBlock`, told of its `SoundType`.
            var type = plain.getSoundType();
            if (b.asItem() instanceof BlockItem item) ask(PLACED, name, "placed", 0, 0, plain, stone, 1, () -> stage.playLocalSound(Stage.AT, (SoundEvent) Vanilla.call(BlockItem.class, item, "getPlaceSound", plain), SoundSource.BLOCKS, (type.getVolume() + 1) / 2, type.getPitch() * 0.8f, false));
            ask(DUG, name, "being dug", 0, 0, plain, stone, 1, () -> mc.getSoundManager().play(new net.minecraft.client.resources.sounds.SimpleSoundInstance(type.getHitSound(), SoundSource.BLOCKS, (type.getVolume() + 1) / 8, type.getPitch() * 0.5f, net.minecraft.client.resources.sounds.SoundInstance.createUnseededRandom(), Stage.AT)));
            // Its own footsteps: over it, through it, and landing on it.
            me.setPos(8.5, 66, 8.5);
            ask(WALKED, name, "walked on", 0, 0, plain, stone, 1, () -> Vanilla.call(Player.class, me, "playStepSound", Stage.AT, plain));
            ask(FALLEN, name, "fallen on", 0, 0, plain, stone, 1, () -> Vanilla.call(LivingEntity.class, me, "playBlockFallSound"));
            me.setPos(8.5, 65, 8.5);
            ask(THROUGH, name, "walked through, over stone", 0, 0, plain, stone, 1, () -> Vanilla.call(Player.class, me, "playStepSound", Stage.UNDER, stone));
        }
        // Every state as it stands: `ClientLevel.doAnimateTick` and its block entity's own tick.
        var at = new BlockPos.MutableBlockPos();
        var luck = net.minecraft.util.RandomSource.create(5);
        for (var b : BuiltInRegistries.BLOCK) {
            if (b.defaultBlockState().isAir()) continue;
            var loud = new ArrayList<BlockState>();
            for (BlockState s : b.getStateDefinition().getPossibleStates()) {
                put(Stage.AT, s); put(Stage.UNDER, stone); heard.clear(); stage.fallen = new ArrayList<>();
                Once once = stands(s, at, luck);
                for (int i = 0; i < 250; i++) { once.run(); stage.fallen.removeIf(f -> !(f[0] instanceof SoundEvent)); if (!stage.fallen.isEmpty()) break; }
                if (!stage.fallen.isEmpty()) loud.add(s);
            }
            boolean quiet = !loud.contains(b.defaultBlockState());
            if (quiet) ask(STANDS, name(b), "standing there " + told(b.defaultBlockState()), 0, 0, b.defaultBlockState(), stone, 6000, stands(b.defaultBlockState(), at, luck));
            for (int i = 0; i < loud.size(); i += Math.max(1, loud.size() / 6)) ask(STANDS, name(b), "standing there " + told(loud.get(i)), 0, 0, loud.get(i), stone, 6000, stands(loud.get(i), at, luck));
        }
        // A jukebox is told its song by number: the names in their order, as the server tells them on joining.
        var songs = Stage.access.registryOrThrow(Registries.JUKEBOX_SONG);
        var q = new ByteArrayOutputStream(); var head = new DataOutputStream(q);
        head.writeShort(songs.size()); for (var song : songs) head.writeUTF(songs.getKey(song).toString());
        head.writeInt(cases); asks.writeTo(q);
        var o = new ByteArrayOutputStream(); new DataOutputStream(o).writeInt(cases); says.writeTo(o);
        AskEntities.write(Path.of(args[0]).resolve("block-sounds.asked.gz"), q); AskEntities.write(Path.of(args[0]).resolve("block-sounds.said.gz"), o);
        System.out.println("cases " + cases + ", sounds " + sounds + ", raw " + o.size());
        System.exit(0);
    }

    static Once stands(BlockState s, BlockPos.MutableBlockPos at, net.minecraft.util.RandomSource luck) {
        luck.setSeed(7);
        var be = s.getBlock() instanceof net.minecraft.world.level.block.EntityBlock ? stage.getBlockEntity(Stage.AT) : null;
        net.minecraft.world.level.block.entity.BlockEntityTicker ticker = be == null ? null : ((net.minecraft.world.level.block.EntityBlock) s.getBlock()).getTicker(stage, s, be.getType());
        return () -> {
            stage.doAnimateTick(8, 65, 8, 1, luck, null, at);
            if (ticker != null) ticker.tick(stage, Stage.AT, s, be);
            stage.fallen.removeIf(f -> !(f[0] instanceof SoundEvent));
        };
    }
}
