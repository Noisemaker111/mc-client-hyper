import com.mojang.blaze3d.platform.NativeImage;
import com.mojang.blaze3d.vertex.VertexConsumer;
import java.io.*;
import java.nio.file.Path;
import java.util.*;
import net.minecraft.client.multiplayer.*;
import net.minecraft.client.particle.*;
import net.minecraft.client.renderer.*;
import net.minecraft.client.renderer.texture.*;
import net.minecraft.core.*;
import net.minecraft.core.particles.*;
import net.minecraft.core.registries.*;
import net.minecraft.network.protocol.game.ClientboundLevelParticlesPacket;
import net.minecraft.resources.ResourceLocation;
import net.minecraft.world.level.biome.*;
import net.minecraft.world.level.block.*;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.*;
import net.minecraft.world.phys.Vec3;
import org.joml.Vector3f;

/**
 * What vanilla's particle engine has in the air: around each block that gives some off, after each particle a server can
 * send, after a block breaks, and in the air of each biome. Particles are random, so each case is run long or often and
 * what is kept is how many there are, where, how big and how they look.
 */
final class AskParticles {
    static final double EYE_X = 8.5, EYE_Y = 66.5, EYE_Z = 12.5;
    static Stage level;
    static ParticleEngine engine;
    static net.minecraft.client.Camera camera;
    static BlockState AIR;

    /** One run of the engine's drawing, a particle at a time. */
    static final class Corners implements VertexConsumer {
        final List<float[]> at = new ArrayList<>(); int colour = -1;
        @Override public VertexConsumer addVertex(float x, float y, float z) { at.add(new float[] { x, y, z, 0, 0 }); return this; }
        @Override public VertexConsumer setColor(int r, int g, int b, int a) { colour = (a & 255) << 24 | (r & 255) << 16 | (g & 255) << 8 | b & 255; return this; } // a byte each, as in the game's own buffer
        @Override public VertexConsumer setUv(float u, float v) { float[] p = at.getLast(); p[3] = u; p[4] = v; return this; }
        @Override public VertexConsumer setUv1(int u, int v) { return this; }
        @Override public VertexConsumer setUv2(int u, int v) { return this; }
        @Override public VertexConsumer setNormal(float x, float y, float z) { return this; }
    }

    static final class Seen {
        int moments; final List<float[]> particles = new ArrayList<>(); final TreeMap<String, Integer> kinds = new TreeMap<>();
        void look() throws Exception {
            moments++;
            var queues = (Map<ParticleRenderType, Queue<Particle>>) Vanilla.get(engine, ParticleEngine.class, "particles");
            for (var e : queues.entrySet()) {
                if (e.getKey() == ParticleRenderType.NO_RENDER || e.getKey() == ParticleRenderType.CUSTOM) continue;
                SHEET = e.getKey() != ParticleRenderType.TERRAIN_SHEET;
                for (Particle p : e.getValue()) {
                    Corners c = new Corners();
                    p.render(c, camera, 1f);
                    for (int i = 0; i + 3 < c.at.size(); i += 4) add(p, c.at.subList(i, i + 4), c.colour);
                }
            }
        }
        void add(Particle p, List<float[]> q, int colour) {
            float x = 0, y = 0, z = 0, u0 = 9, v0 = 9, u1 = -9, v1 = -9;
            for (float[] c : q) { x += c[0] / 4; y += c[1] / 4; z += c[2] / 4; u0 = Math.min(u0, c[3]); u1 = Math.max(u1, c[3]); v0 = Math.min(v0, c[4]); v1 = Math.max(v1, c[4]); }
            float size = (float) Math.sqrt(Math.pow(q.get(0)[0] - q.get(1)[0], 2) + Math.pow(q.get(0)[1] - q.get(1)[1], 2) + Math.pow(q.get(0)[2] - q.get(1)[2], 2)) / 2;
            float a = (colour >>> 24) / 255f;
            float[] l = AskParticles.look(u0, v0, u1, v1, a);
            particles.add(new float[] { (float) (x + EYE_X - 8.5), (float) (y + EYE_Y - 65), (float) (z + EYE_Z - 8.5), size, l[0] * (colour >> 16 & 255) / 255f * a, l[1] * (colour >> 8 & 255) / 255f * a, l[2] * (colour & 255) / 255f * a, l[3] * a, moments - 1 });
            kinds.merge(p.getClass().getSimpleName(), 1, Integer::sum);
        }
        static final int PARTS = 10;
        /** The edge, the average and the other edge of one thing about them. */
        static float[] spots(List<float[]> of, int k) {
            if (of.isEmpty()) return new float[3];
            float[] v = new float[of.size()]; double sum = 0;
            for (int i = 0; i < v.length; i++) sum += v[i] = of.get(i)[k];
            Arrays.sort(v);
            return new float[] { v[(int) (0.1f * (v.length - 1))], (float) (sum / v.length), v[(int) (0.9f * (v.length - 1))] };
        }
        void write(DataOutputStream o) throws IOException {
            o.writeFloat((float) particles.size() / moments);
            for (int k = 0; k < 4; k++) for (float x : spots(particles, k)) o.writeFloat(x);
            for (int k = 4; k < 8; k++) { double sum = 0; for (float[] p : particles) sum += p[k]; o.writeFloat(particles.isEmpty() ? 0 : (float) (sum / particles.size())); }
            // How far luck moves each of those: the same asked of ten parts of the watching, one after another.
            for (int k = 0; k < 8; k++) {
                float[][] parts = new float[PARTS][];
                for (int part = 0; part < PARTS; part++) { int now = part; parts[part] = spots(particles.stream().filter(p -> (int) ((long) p[8] * PARTS / moments) == now).toList(), k); }
                for (int spot = k < 4 ? 0 : 1; spot < (k < 4 ? 3 : 2); spot++) { // of its colour only the average
                    double sum = 0, squares = 0; for (float[] p : parts) { sum += p[spot]; squares += (double) p[spot] * p[spot]; }
                    o.writeFloat((float) Math.sqrt(Math.max(0, squares / PARTS - sum * sum / PARTS / PARTS) / (PARTS - 1)));
                }
            }
        }
    }

    static final Map<Long, float[]> looks = new HashMap<>();
    /** The mean colour of a piece of an atlas, times its alpha, and that alpha: what is left of it from far off. */
    static float[] look(float u0, float v0, float u1, float v1, float opacity) {
        for (String name : new String[] { "particles", "blocks" }) for (TextureAtlasSprite s : Vanilla.atlases.get(ResourceLocation.withDefaultNamespace("textures/atlas/" + name + ".png")).values()) {
            float mu = (u0 + u1) / 2, mv = (v0 + v1) / 2;
            if (mu < s.getU0() || mu > s.getU1() || mv < s.getV0() || mv > s.getV1() || SHEET != name.equals("particles")) continue;
            long key = ((long) System.identityHashCode(s) << 32) ^ Float.floatToIntBits(u0) * 31L ^ Float.floatToIntBits(v0) ^ Float.floatToIntBits(opacity) * 961L;
            return looks.computeIfAbsent(key, k -> {
                NativeImage image = (NativeImage) Vanilla.get(s.contents(), SpriteContents.class, "originalImage");
                float[] sum = new float[4];
                for (int j = 0; j < 8; j++) for (int i = 0; i < 8; i++) {
                    float u = (u0 + (u1 - u0) * (i + 0.5f) / 8 - s.getU0()) / (s.getU1() - s.getU0()), v = (v0 + (v1 - v0) * (j + 0.5f) / 8 - s.getV0()) / (s.getV1() - s.getV0());
                    int c = image.getPixelRGBA(Math.clamp((int) (u * s.contents().width()), 0, s.contents().width() - 1), Math.clamp((int) (v * s.contents().height()), 0, s.contents().height() - 1));
                    float a = (c >>> 24) / 255f;
                    if (a * opacity < 0.1f) continue; // `particle.fsh` drops these
                    sum[0] += (c & 255) / 255f * a / 64; sum[1] += (c >> 8 & 255) / 255f * a / 64; sum[2] += (c >> 16 & 255) / 255f * a / 64; sum[3] += a / 64;
                }
                return sum;
            });
        }
        throw new IllegalStateException("a particle drawn from no sprite");
    }
    /** Particles have an atlas of their own; bits of blocks and items come from the blocks'. */
    static boolean SHEET;

    record Case(String thing, int kind, int biome, BlockState block, BlockState under, BlockState everywhere, byte[] packet, int[] ticks) {}
    static final List<Case> cases = new ArrayList<>();
    static int plains;

    static ParticleOptions options(ParticleType<?> t) {
        if (t instanceof SimpleParticleType s) return s;
        BlockState stone = Blocks.STONE.defaultBlockState();
        for (ParticleOptions o : new ParticleOptions[] {
            new BlockParticleOption(ParticleTypes.BLOCK, stone), new BlockParticleOption(ParticleTypes.BLOCK_MARKER, Blocks.BARRIER.defaultBlockState()), new BlockParticleOption(ParticleTypes.FALLING_DUST, Blocks.SAND.defaultBlockState()),
            new BlockParticleOption(ParticleTypes.DUST_PILLAR, stone), new DustParticleOptions(new Vector3f(1, 0, 0), 1), new DustColorTransitionOptions(new Vector3f(1, 0, 0), new Vector3f(0, 0, 1), 1),
            ColorParticleOption.create(ParticleTypes.ENTITY_EFFECT, 0xff3355cc), new ItemParticleOption(ParticleTypes.ITEM, new net.minecraft.world.item.ItemStack(net.minecraft.world.item.Items.APPLE)),
            new SculkChargeParticleOptions(0), new ShriekParticleOption(0), new VibrationParticleOption(new net.minecraft.world.level.gameevent.BlockPositionSource(new BlockPos(8, 70, 8)), 20) }) if (o.getType() == t) return o;
        return null;
    }

    static boolean gives(Block b) { try { return b.getClass().getMethod("animateTick", BlockState.class, net.minecraft.world.level.Level.class, BlockPos.class, net.minecraft.util.RandomSource.class).getDeclaringClass() != Block.class; } catch (NoSuchMethodException e) { throw new IllegalStateException(e); } }

    static void questions() throws Exception {
        AIR = Blocks.AIR.defaultBlockState(); plains = World.biomeId("plains");
        for (Block b : BuiltInRegistries.BLOCK) {
            if (!gives(b) && b != Blocks.LAVA && b != Blocks.WATER) continue;
            // Which way it faces and whether it burns change what it gives off; the rest of its states do not.
            Set<String> seen = new HashSet<>();
            for (BlockState s : b.getStateDefinition().getPossibleStates()) {
                StringBuilder how = new StringBuilder(BuiltInRegistries.BLOCK.getKey(b).getPath());
                boolean plain = true;
                for (Property<?> p : s.getProperties()) {
                    if (Set.of("facing", "face", "lit", "candles", "level", "vault_state", "trial_spawner_state", "axis", "hanging").contains(p.getName())) {
                        if (p.getName().equals("level") && !Set.of("0", "3").contains(s.getValue(p).toString())) plain = false;
                        how.append(' ').append(p.getName()).append('=').append(s.getValue(p));
                    } else if (p.getName().equals("power")) plain &= s.getValue(p).equals(15);
                    else plain &= s.getValue(p).equals(b.defaultBlockState().getValue(p));
                }
                if (plain && seen.add(how.toString())) cases.add(new Case(how.toString(), 0, plains, s, b instanceof BaseFireBlock ? Blocks.STONE.defaultBlockState() : AIR, AIR, new byte[0], new int[0]));
            }
        }
        for (ParticleType<?> t : BuiltInRegistries.PARTICLE_TYPE) {
            ParticleOptions o = options(t);
            if (o == null) throw new IllegalStateException("no way to ask for " + BuiltInRegistries.PARTICLE_TYPE.getKey(t));
            byte[] sent = BlockEntities.encode(new ClientboundLevelParticlesPacket(o, true, 8.5, 65.5, 8.5, 0.25f, 0.25f, 0.25f, 0.1f, 30));
            cases.add(new Case("sent " + BuiltInRegistries.PARTICLE_TYPE.getKey(t).getPath(), 1, plains, AIR, AIR, AIR, sent, new int[] { 1, 4, 10, 20, 40 }));
        }
        for (Block b : List.of(Blocks.STONE, Blocks.OAK_PLANKS, Blocks.GRASS_BLOCK, Blocks.GLASS, Blocks.OAK_LEAVES, Blocks.STONE_SLAB, Blocks.TORCH, Blocks.SAND, Blocks.OAK_FENCE))
            cases.add(new Case("broken " + BuiltInRegistries.BLOCK.getKey(b).getPath(), 2, plains, b.defaultBlockState(), AIR, AIR, new byte[0], new int[] { 1, 4, 10, 20 }));
        for (String b : List.of("crimson_forest", "warped_forest", "soul_sand_valley", "basalt_deltas")) cases.add(new Case("the air of " + b, 3, World.biomeId(b), AIR, AIR, AIR, new byte[0], new int[0]));
        cases.add(new Case("under water", 3, plains, AIR, AIR, Blocks.WATER.defaultBlockState(), new byte[0], new int[0]));
    }

    /** Hears what an event would put in the air, and puts nothing there. */
    static final class Told extends ParticleEngine {
        static StringBuilder all;
        Told() { super(null, null); }
        @Override public Particle createParticle(ParticleOptions o, double a, double b, double c, double d, double e, double f) { all.append(o.getType() + (o instanceof net.minecraft.core.particles.SimpleParticleType ? "" : o instanceof ItemParticleOption i ? "" + i.getItem().getItem() : o instanceof BlockParticleOption i ? "" + i.getState() : o instanceof SculkChargeParticleOptions i ? "" + i.roll() : "")).append(String.format(" %.3f %.3f %.3f %.3f %.3f %.3f;", a, b, c, d, e, f)); return null; }
        @Override public void destroy(BlockPos p, BlockState s) { all.append("broken ").append(s); }
    }
    static LevelRenderer renderer;
    static byte[] event(int number, int data) { return java.nio.ByteBuffer.allocate(8).putInt(number).putInt(data).array(); }

    /** Every level event a server can send, told everything it might be, at blocks of every sort it asks about: once for each thing it shows. */
    static void events() throws Exception {
        AIR = Blocks.AIR.defaultBlockState(); plains = World.biomeId("plains");
        var mc = Vanilla.minecraft; Class<?> game = net.minecraft.client.Minecraft.class;
        renderer = (LevelRenderer) Vanilla.get(level, ClientLevel.class, "levelRenderer");
        Vanilla.set(renderer, LevelRenderer.class, "level", level); Vanilla.set(renderer, LevelRenderer.class, "playingJukeboxSongs", new HashMap<>());
        Vanilla.set(mc, game, "soundManager", Vanilla.blank(Noises.Ears.class)); Vanilla.set(mc, game, "gui", Vanilla.blank(Noises.Bare.class));
        var numbers = new TreeSet<Integer>();
        for (var f : net.minecraft.world.level.block.LevelEvent.class.getDeclaredFields()) if (f.getType() == int.class) numbers.add((Integer) f.get(null));
        BlockState stone = Blocks.STONE.defaultBlockState();
        var blocks = new ArrayList<BlockState>(List.of(AIR, stone));
        for (Block b : List.of(Blocks.GRASS_BLOCK, Blocks.WATER, Blocks.WHEAT, Blocks.STONE_SLAB, Blocks.COMPOSTER, Blocks.TURTLE_EGG, Blocks.SCULK, Blocks.SCULK_VEIN, Blocks.LIGHTNING_ROD)) blocks.add(b.defaultBlockState());
        blocks.add(Blocks.POINTED_DRIPSTONE.defaultBlockState().setValue(PointedDripstoneBlock.TIP_DIRECTION, net.minecraft.core.Direction.DOWN));
        var quiet = Vanilla.blank(Told.class);
        for (int number : numbers) {
            var shown = new HashSet<String>();
            for (int data : new int[] { 0, 1, 2, 3, 5, 10, 15, 64, 65, 100, 128, 319, 448, 1000, 0x3355cc, -1 }) for (BlockState b : blocks) {
                if (shown.size() >= 6) break; // all of it said a few ways says the same
                if (number == 1500 && !b.is(Blocks.COMPOSTER)) continue; // no other block sends it
                if ((number == 2001 || number == 3008) && data != Block.getId(b)) { if (data != 0) continue; }
                int told = number == 2001 || number == 3008 ? Block.getId(b) : data;
                level.block = b; level.under = stone; level.everywhere = AIR; level.random.setSeed(5);
                Told.all = new StringBuilder(); Vanilla.set(mc, game, "particleEngine", quiet);
                try { show(number, told); } catch (IndexOutOfBoundsException e) { continue; } // no server says that: vanilla has no answer
                if (Told.all.isEmpty() || !shown.add(Told.all.toString())) continue;
                cases.add(new Case("level event " + number + " with " + told + " at " + BuiltInRegistries.BLOCK.getKey(b.getBlock()).getPath(), 4, plains, b, stone, AIR, event(number, told), new int[] { 1, 5, 15, 40 }));
            }
            if (shown.isEmpty()) cases.add(new Case("level event " + number + " shows nothing", 4, plains, AIR, stone, AIR, event(number, 0), new int[] { 1, 5 }));
        }
        Vanilla.set(mc, game, "particleEngine", engine);
        System.out.println("level events " + numbers.size() + ", ways to show them " + cases.size());
    }
    static void show(int number, int data) { if (number == 1023 || number == 1028 || number == 1038) renderer.globalLevelEvent(number, Stage.AT, data); else renderer.levelEvent(number, Stage.AT, data); }

    static void start(Case c) {
        engine.setLevel(level); // forgets every particle
        var biome = Stage.access.registryOrThrow(Registries.BIOME).getHolderOrThrow(World.biomes.get(c.biome).key());
        Vanilla.set(level, net.minecraft.world.level.Level.class, "biomeManager", new BiomeManager((x, y, z) -> biome, 0));
        level.block = c.kind == 2 ? AIR : c.block; level.under = c.under; level.everywhere = c.everywhere;
        // A campfire's smoke comes from the block entity's own ticks.
        level.held = level.block.getBlock() instanceof EntityBlock e ? e.newBlockEntity(Stage.AT, level.block) : null;
        if (level.held != null) level.held.setLevel(level);
        ticker = level.held == null ? null : level.block.getTicker(level, (net.minecraft.world.level.block.entity.BlockEntityType) level.held.getType());
    }
    static final Random LUCK = new Random(1);
    static long near = gap(4096), far = gap(32768); // tries until the next hit, instead of rolling for each
    static long gap(int odds) { return 1 + (long) (Math.log(1 - LUCK.nextDouble()) / Math.log(1 - 1.0 / odds)); }
    /**
     * `animateTick` tries 667 blocks up to 16 away and 667 up to 32 away, so the one block beside the viewer is hit once in
     * 4,096 and once in 32,768 of them. Told to look no further than 0 away, it hits that block every time.
     */
    static void step(Case c) {
        if (c.kind == 3) level.animateTick(8, 65, 8);
        else {
            for (; near < 667; near += gap(4096)) hit();
            for (; far < 667; far += gap(32768)) hit();
            near -= 667; far -= 667;
        }
        if (ticker != null) ticker.tick(level, Stage.AT, level.block, level.held);
        engine.tick();
    }
    static net.minecraft.world.level.block.entity.BlockEntityTicker ticker;
    static void hit() { level.doAnimateTick(8, 65, 8, 1, level.random, null, new BlockPos.MutableBlockPos()); }

    /** What is rare is watched for longer: few of it say little of where it goes. What never shows is not waited for. */
    static final int ENOUGH = 6000, LONGEST = 240_000, TRIES = 60, MOST_TRIES = 1000;

    static List<Seen> run(Case c) throws Exception {
        List<Seen> all = new ArrayList<>();
        if (c.ticks.length == 0) {
            start(c);
            for (int t = 0; t < 400; t++) step(c);
            Seen s = new Seen();
            int least = c.kind == 3 ? 400 : 8000;
            for (int t = 0; t < least || t < LONGEST && !s.particles.isEmpty() && s.particles.size() < ENOUGH; t++) { step(c); if (t % (c.kind == 3 ? 40 : 10) == 0) s.look(); }
            return List.of(s);
        }
        for (int t : c.ticks) all.add(new Seen());
        for (int again = 0; again < TRIES || again < MOST_TRIES && all.stream().anyMatch(s -> !s.particles.isEmpty() && s.particles.size() < ENOUGH); again++) {
            start(c);
            if (c.kind == 1) ((ClientboundLevelParticlesPacket) BlockEntities.codecPacket(c.packet)).handle(Stage.connection);
            else if (c.kind == 4) { var told = java.nio.ByteBuffer.wrap(c.packet); show(told.getInt(), told.getInt()); }
            else engine.destroy(Stage.AT, c.block);
            for (int t = 1, i = 0; i < c.ticks.length; t++) { engine.tick(); if (t == c.ticks[i]) all.get(i++).look(); }
        }
        return all;
    }

    public static void main(String[] args) throws Exception {
        Vanilla.start();
        level = Stage.start();
        var mc = Vanilla.minecraft;
        Class<?> game = net.minecraft.client.Minecraft.class;
        Vanilla.atlas("particles", "particles", 0);
        Vanilla.set(null, com.mojang.blaze3d.systems.RenderSystem.class, "renderThread", Thread.currentThread());
        Vanilla.set(null, com.mojang.blaze3d.systems.RenderSystem.class, "MAX_SUPPORTED_TEXTURE_SIZE", 16384);
        // `createParticle` finds sprites by name; the description of each particle names them.
        engine = new ParticleEngine(level, (TextureManager) Vanilla.get(mc, game, "textureManager"));
        var sprites = Vanilla.atlases.get(ResourceLocation.withDefaultNamespace("textures/atlas/particles.png"));
        for (var e : ((Map<ResourceLocation, Object>) Vanilla.get(engine, ParticleEngine.class, "spriteSets")).entrySet()) {
            ResourceLocation file = ResourceLocation.fromNamespaceAndPath(e.getKey().getNamespace(), "particles/" + e.getKey().getPath() + ".json");
            var named = (Optional<List<ResourceLocation>>) Vanilla.call(ParticleEngine.class, engine, "loadParticleDescription", e.getKey(), Vanilla.resources.getResource(file).orElseThrow());
            List<TextureAtlasSprite> list = new ArrayList<>();
            for (ResourceLocation id : named.orElse(List.of())) list.add(Objects.requireNonNull(sprites.get(id), id.toString()));
            Vanilla.set(e.getValue(), e.getValue().getClass(), "sprites", list);
        }
        Vanilla.set(mc, game, "particleEngine", engine);
        Vanilla.set(mc, game, "gameThread", Thread.currentThread());
        var mode = Vanilla.blank(MultiPlayerGameMode.class);
        Vanilla.set(mode, MultiPlayerGameMode.class, "localPlayerMode", net.minecraft.world.level.GameType.SURVIVAL);
        Vanilla.set(mc, game, "gameMode", mode);
        camera = new net.minecraft.client.Camera();
        Vanilla.call(net.minecraft.client.Camera.class, camera, "setRotation", 180f, 0f);
        Vanilla.set(camera, net.minecraft.client.Camera.class, "position", new Vec3(EYE_X, EYE_Y, EYE_Z)); Vanilla.set(camera, net.minecraft.client.Camera.class, "initialized", true);
        GameRenderer renderer = Vanilla.blank(GameRenderer.class);
        Vanilla.set(renderer, GameRenderer.class, "mainCamera", camera);
        Vanilla.set(mc, game, "gameRenderer", renderer);
        Vanilla.set(Vanilla.get(level, ClientLevel.class, "levelRenderer"), LevelRenderer.class, "minecraft", mc);
        level.particles = true;
        AskEntities.codec = (net.minecraft.network.codec.StreamCodec) net.minecraft.network.protocol.game.GameProtocols.CLIENTBOUND_TEMPLATE.bind(net.minecraft.network.RegistryFriendlyByteBuf.decorator(Stage.access)).codec();

        keep(Path.of(args[0]), "particles", AskParticles::questions);
        keep(Path.of(args[0]), "level-events", AskParticles::events);
    }

    interface Questions { void ask() throws Exception; }
    static void keep(Path to, String family, Questions questions) throws Exception {
        cases.clear(); questions.ask();
        Map<String, Set<String>> left = new TreeMap<>();
        var asked = new ByteArrayOutputStream(); var q = new DataOutputStream(asked);
        var said = new ByteArrayOutputStream(); var o = new DataOutputStream(said);
        int n = 0;
        for (Case c : cases) {
            List<Seen> all;
            try { all = run(c); } catch (RuntimeException e) { left.computeIfAbsent(e + " " + Arrays.stream(e.getStackTrace()).limit(3).toList(), k -> new TreeSet<>()).add(c.thing); continue; }
            Set<String> kinds = new TreeSet<>(); for (Seen s : all) kinds.addAll(s.kinds.keySet());
            if (kinds.isEmpty()) { left.computeIfAbsent("nothing in the air", k -> new TreeSet<>()).add(c.thing); if (c.kind != 0 && c.kind != 4) continue; }
            q.writeByte(c.kind); q.writeByte(c.biome); q.writeShort(Block.getId(c.block)); q.writeShort(Block.getId(c.under)); q.writeShort(Block.getId(c.everywhere)); q.writeShort(c.packet.length); q.write(c.packet); q.writeByte(c.ticks.length); for (int t : c.ticks) q.writeShort(t);
            o.writeUTF(c.thing); o.writeUTF(String.join(", ", kinds)); o.writeByte(c.ticks.length); for (int t : c.ticks) o.writeShort(t);
            for (Seen s : all) s.write(o);
            n++;
        }
        var whole = new ByteArrayOutputStream(); new DataOutputStream(whole).writeInt(n); asked.writeTo(whole);
        var told = new ByteArrayOutputStream(); new DataOutputStream(told).writeInt(n); said.writeTo(told);
        AskEntities.write(to.resolve(family + ".asked.gz"), whole); AskEntities.write(to.resolve(family + ".said.gz"), told);
        System.out.println(family + " " + n + ", raw " + said.size());
        left.forEach((why, what) -> System.out.println("left out, " + why + ": " + what));
    }
}
