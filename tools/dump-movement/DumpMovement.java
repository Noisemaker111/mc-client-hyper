import java.io.*;
import java.lang.reflect.*;
import java.nio.file.*;
import java.util.*;
import net.minecraft.SharedConstants;
import net.minecraft.client.ClientRecipeBook;
import net.minecraft.client.Minecraft;
import net.minecraft.client.Options;
import net.minecraft.client.multiplayer.*;
import net.minecraft.client.player.*;
import net.minecraft.client.renderer.LevelRenderer;
import net.minecraft.core.*;
import net.minecraft.core.registries.*;
import net.minecraft.network.protocol.Packet;
import net.minecraft.resources.*;
import net.minecraft.server.Bootstrap;
import net.minecraft.server.RegistryLayer;
import net.minecraft.server.packs.PackType;
import net.minecraft.server.packs.repository.ServerPacksSource;
import net.minecraft.server.packs.resources.MultiPackResourceManager;
import net.minecraft.sounds.*;
import net.minecraft.stats.StatsCounter;
import net.minecraft.tags.BlockTags;
import net.minecraft.util.profiling.InactiveProfiler;
import net.minecraft.world.Difficulty;
import net.minecraft.world.effect.*;
import net.minecraft.world.entity.*;
import net.minecraft.world.entity.ai.attributes.*;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.item.*;
import net.minecraft.world.level.*;
import net.minecraft.world.level.block.*;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.*;
import net.minecraft.world.level.dimension.*;
import net.minecraft.world.level.material.FluidState;
import net.minecraft.world.phys.Vec3;
import net.minecraft.world.phys.shapes.*;
import sun.misc.Unsafe;

/**
 * What vanilla's code says of moving among blocks, and what its own player does: `facts` writes the table the client moves by,
 * `answers` runs the real `LocalPlayer.tick()` through made-up places and keys and writes where each tick leaves it.
 */
public final class DumpMovement {
    static { SharedConstants.tryDetectVersion(); Bootstrap.bootStrap(); }

    /** Reaching into what vanilla keeps to itself. */
    static final class Vanilla {
        static final Unsafe UNSAFE;

        static {
            try {
                Field f = Unsafe.class.getDeclaredField("theUnsafe");
                f.setAccessible(true);
                UNSAFE = (Unsafe) f.get(null);
            } catch (ReflectiveOperationException e) { throw new ExceptionInInitializerError(e); }
        }

        static Field field(Class<?> owner, String name) {
            try { Class.forName(owner.getName(), true, owner.getClassLoader()); } catch (ClassNotFoundException e) { throw new IllegalStateException(e); }
            for (Class<?> c = owner; c != null; c = c.getSuperclass()) {
                try { return c.getDeclaredField(name); } catch (NoSuchFieldException e) { /* the parent may have it */ }
            }
            throw new IllegalStateException(owner + " has no field " + name);
        }

        static void set(Object target, Class<?> owner, String name, Object value) {
            Field f = field(owner, name);
            Object base = target == null ? UNSAFE.staticFieldBase(f) : target;
            long at = target == null ? UNSAFE.staticFieldOffset(f) : UNSAFE.objectFieldOffset(f);
            if (f.getType() == boolean.class) UNSAFE.putBoolean(base, at, (Boolean) value);
            else if (f.getType() == int.class) UNSAFE.putInt(base, at, (Integer) value);
            else if (f.getType() == long.class) UNSAFE.putLong(base, at, (Long) value);
            else if (f.getType() == float.class) UNSAFE.putFloat(base, at, (Float) value);
            else UNSAFE.putObject(base, at, value);
        }

        static Object get(Object target, Class<?> owner, String name) {
            Field f = field(owner, name);
            return target == null ? UNSAFE.getObject(UNSAFE.staticFieldBase(f), UNSAFE.staticFieldOffset(f)) : UNSAFE.getObject(target, UNSAFE.objectFieldOffset(f));
        }

        static float number(Object target, Class<?> owner, String name) { return UNSAFE.getFloat(target, UNSAFE.objectFieldOffset(field(owner, name))); }
        @SuppressWarnings("unchecked")
        static <T> T blank(Class<T> c) {
            try { return (T) UNSAFE.allocateInstance(c); } catch (InstantiationException e) { throw new IllegalStateException(e); }
        }

        static Object call(Class<?> owner, Object target, String name, Object... args) {
            for (Method m : owner.getDeclaredMethods()) {
                if (m.getName().equals(name) && m.getParameterCount() == args.length) {
                    try { m.setAccessible(true); return m.invoke(target, args); }
                    catch (ReflectiveOperationException e) { throw new IllegalStateException(name, e); }
                }
            }
            throw new IllegalStateException(owner + " has no method " + name);
        }

        @SuppressWarnings({"unchecked", "rawtypes"})
        static void tags() {
            var pack = net.minecraft.server.packs.repository.ServerPacksSource.createVanillaPackSource();
            var data = new MultiPackResourceManager(PackType.SERVER_DATA, List.of(pack));
            for (net.minecraft.core.Registry registry : net.minecraft.core.registries.BuiltInRegistries.REGISTRY) {
                var loader = new net.minecraft.tags.TagLoader<net.minecraft.core.Holder>(id -> registry.getHolder((ResourceLocation) id), net.minecraft.core.registries.Registries.tagsDirPath(registry.key()));
                Map bound = new HashMap();
                loader.loadAndBuild(data).forEach((id, held) -> bound.put(net.minecraft.tags.TagKey.create(registry.key(), id), new ArrayList<>(held)));
                registry.bindTags(bound);
            }
        }
    }

    // ---- a client level of blocks and nothing else ----

    static class Yard extends ClientLevel {
        int x0, y0, z0, nx, ny, nz;
        BlockState[] blocks = new BlockState[0];
        /** A chunk that has not come. */
        boolean lacks; int lackX, lackZ;
        Yard(ClientPacketListener c, ClientLevelData d, Holder<DimensionType> dimension) {
            super(c, d, Level.OVERWORLD, dimension, 8, 8, () -> InactiveProfiler.INSTANCE, Vanilla.blank(LevelRenderer.class), false, 0L);
        }
        @Override public BlockState getBlockState(BlockPos p) {
            int x = p.getX() - x0, y = p.getY() - y0, z = p.getZ() - z0;
            return lacks && p.getX() >> 4 == lackX && p.getZ() >> 4 == lackZ || x < 0 || y < 0 || z < 0 || x >= nx || y >= ny || z >= nz ? Blocks.AIR.defaultBlockState() : blocks[(y * nz + z) * nx + x];
        }
        @Override public FluidState getFluidState(BlockPos p) { return getBlockState(p).getFluidState(); }
        @Override public BlockEntity getBlockEntity(BlockPos p) { return null; }
        @Override public boolean hasChunk(int x, int z) { return !(lacks && x == lackX && z == lackZ); }
        @Override public BlockGetter getChunkForCollisions(int x, int z) { return hasChunk(x, z) ? this : null; }
        boolean rains;
        @Override public boolean isRainingAt(BlockPos p) { return rains; }
        @Override public boolean setBlock(BlockPos p, BlockState s, int how, int deep) {
            blocks[((p.getY() - y0) * nz + p.getZ() - z0) * nx + p.getX() - x0] = s;
            told("block", p.getX(), p.getY(), p.getZ(), Block.getId(s));
            return true;
        }
        @Override public void addParticle(net.minecraft.core.particles.ParticleOptions o, double a, double b, double c, double d, double e, double f) {
            told("particle", BuiltInRegistries.PARTICLE_TYPE.getKey(o.getType()).getPath(), o instanceof net.minecraft.core.particles.BlockParticleOption s ? Block.getId(s.getState()) : 0, a, b, c, d, e, f);
        }
        @Override public void playSeededSound(Player p, double x, double y, double z, Holder<SoundEvent> s, SoundSource o, float v, float w, long r) { heard(s.value(), o, x, y, z, v, w); }
        @Override public void playSeededSound(Player p, Entity e, Holder<SoundEvent> s, SoundSource o, float v, float w, long r) { heard(s.value(), o, e.getX(), e.getY(), e.getZ(), v, w); }
        @Override public void playLocalSound(Entity e, SoundEvent s, SoundSource o, float v, float w) { heard(s, o, e.getX(), e.getY(), e.getZ(), v, w); }
        @Override public void playLocalSound(double x, double y, double z, SoundEvent s, SoundSource o, float v, float w, boolean d) { heard(s, o, x, y, z, v, w); }
    }
    static void heard(SoundEvent s, SoundSource o, double x, double y, double z, float v, float w) { told("sound", s.getLocation().getPath(), o.ordinal(), x, y, z, v, w); }
    /** What a tick gave off, a line each: numbers by their bits. */
    static final StringBuilder told = new StringBuilder();
    static void told(Object... what) {
        for (Object o : what) told.append(o instanceof Double d ? Long.toUnsignedString(bits(d)) : o instanceof Float f ? Integer.toUnsignedString(Float.floatToIntBits(f + 0F)) : o.toString()).append(' ');
        told.setCharAt(told.length() - 1, '\n');
    }
    static final class Quiet extends ClientPacketListener {
        Quiet() { super(null, null, null); }
        @Override public void send(Packet<?> p) {
            var b = new net.minecraft.network.RegistryFriendlyByteBuf(io.netty.buffer.Unpooled.buffer(), access);
            coder.codec().encode(b, (Packet) p);
            Object[] line = new Object[1 + b.readableBytes()];
            line[0] = "packet"; for (int i = 1; i < line.length; i++) line[i] = b.readUnsignedByte();
            told(line);
        }
    }
    static final class Silent extends net.minecraft.client.sounds.SoundManager {
        Silent() { super(null); }
        @Override public void play(net.minecraft.client.resources.sounds.SoundInstance s) {
            Class<?> own = net.minecraft.client.resources.sounds.AbstractSoundInstance.class;
            told("start", s.getLocation().getPath(), Vanilla.number(s, own, "volume"), Vanilla.number(s, own, "pitch"));
        }
    }

    static Yard yard;
    static Quiet connection;
    static net.minecraft.core.RegistryAccess access;
    static net.minecraft.network.ProtocolInfo<net.minecraft.network.protocol.game.ServerGamePacketListener> coder;
    static MultiPlayerGameMode mode;
    static Holder<DimensionType> overworld, nether;

    static void start() throws Exception {
        Vanilla.tags();
        var data = new MultiPackResourceManager(PackType.SERVER_DATA, List.of(ServerPacksSource.createVanillaPackSource()));
        var layers = RegistryLayer.createRegistryAccess();
        var worldgen = RegistryDataLoader.load(data, layers.getAccessForLoading(RegistryLayer.WORLDGEN), RegistryDataLoader.WORLDGEN_REGISTRIES);
        access = layers.replaceFrom(RegistryLayer.WORLDGEN, worldgen).compositeAccess();
        coder = net.minecraft.network.protocol.game.GameProtocols.SERVERBOUND_TEMPLATE.bind(net.minecraft.network.RegistryFriendlyByteBuf.decorator(access));
        Class<?> mcc = Minecraft.class;
        var mc = Vanilla.blank(Minecraft.class);
        Vanilla.set(null, mcc, "instance", mc);
        Vanilla.set(mc, mcc, "gameDirectory", new File("/nonexistent"));
        Vanilla.set(mc, mcc, "options", new Options(mc, new File("/nonexistent")));
        Vanilla.set(mc, mcc, "gameThread", Thread.currentThread());
        Vanilla.set(mc, mcc, "profiler", InactiveProfiler.INSTANCE);
        Vanilla.set(mc, mcc, "soundManager", Vanilla.blank(Silent.class));
        Vanilla.set(mc, mcc, "tutorial", Vanilla.blank(net.minecraft.client.tutorial.Tutorial.class));
        mode = Vanilla.blank(MultiPlayerGameMode.class);
        Vanilla.set(mode, MultiPlayerGameMode.class, "localPlayerMode", GameType.SURVIVAL);
        Vanilla.set(mc, mcc, "gameMode", mode);
        connection = Vanilla.blank(Quiet.class);
        Class<?> link = ClientPacketListener.class;
        Vanilla.set(connection, link, "registryAccess", access);
        Vanilla.set(connection, link, "playerInfoMap", new HashMap<>());
        Vanilla.set(connection, link, "enabledFeatures", net.minecraft.world.flag.FeatureFlags.VANILLA_SET);
        Vanilla.set(connection, link, "potionBrewing", net.minecraft.world.item.alchemy.PotionBrewing.bootstrap(net.minecraft.world.flag.FeatureFlags.VANILLA_SET));
        Vanilla.set(connection, link, "random", net.minecraft.util.RandomSource.create());
        Vanilla.set(connection, link, "scoreboard", new net.minecraft.world.scores.Scoreboard());
        Vanilla.set(connection, link, "localGameProfile", new com.mojang.authlib.GameProfile(new UUID(0, 1), "Someone"));
        Vanilla.set(connection, ClientCommonPacketListenerImpl.class, "minecraft", mc);
        var levelData = new ClientLevel.ClientLevelData(Difficulty.NORMAL, false, false);
        var dims = access.registryOrThrow(Registries.DIMENSION_TYPE);
        overworld = dims.getHolderOrThrow(BuiltinDimensionTypes.OVERWORLD);
        nether = dims.getHolderOrThrow(BuiltinDimensionTypes.NETHER);
        yard = new Yard(connection, levelData, overworld);
        Vanilla.set(connection, link, "level", yard);
        Vanilla.set(connection, link, "levelData", levelData);
        Vanilla.set(mc, mcc, "level", yard);
    }

    // ---- which of the listed rules ran ----

    /** The movement rules of `tools/client-list/list.tsv.gz`, and those vanilla came by since last asked. */
    public static final class Ran {
        static final List<String> rules = new ArrayList<>();
        static final Map<String, Integer> number = new HashMap<>();
        static final BitSet now = new BitSet();
        static final Map<Object, Map<String, Integer>> ofBlock = new IdentityHashMap<>();
        /** Called first thing by every listed function: `what` is the rule's name, or `block <word>` for one of each block's own. */
        public static void at(String what, Object self) {
            if (!what.startsWith("block ")) { Integer n = number.get(what); if (n != null) now.set(n); return; }
            Integer n = ofBlock.computeIfAbsent(self, k -> new HashMap<>()).computeIfAbsent(what.substring(6), k -> number.getOrDefault("block " + BuiltInRegistries.BLOCK.getKey((Block) self).getPath() + " " + k, -1));
            if (n >= 0) now.set(n);
        }
        /** Has every function the list names say that it ran. In a class of its own: the outer one starts Minecraft as it loads, too early to be told of its classes. */
        public static void premain(String list, java.lang.instrument.Instrumentation on) throws Exception {
            Map<String, Map<String, String>> watched = new HashMap<>();
            try (var in = new BufferedReader(new InputStreamReader(new java.util.zip.GZIPInputStream(new FileInputStream(list))))) {
                for (String l; (l = in.readLine()) != null; ) {
                    String[] p = l.split("\t");
                    if (!p[0].equals("movement rule")) continue;
                    String name = p[1], owner = p[2].substring(0, p[2].lastIndexOf('.')), method = p[2].substring(p[2].lastIndexOf('.') + 1);
                    if (name.startsWith("block ")) { String[] w = name.split(" "); name = w[0] + " " + w[1] + " " + w[2]; watched.computeIfAbsent(owner, k -> new HashMap<>()).put(method, "block " + w[2]); }
                    else watched.computeIfAbsent(owner, k -> new HashMap<>()).put(method, name);
                    Ran.number.put(name, Ran.rules.size()); Ran.rules.add(p[1]);
                }
            }
            on.addTransformer(new java.lang.instrument.ClassFileTransformer() {
                @Override public byte[] transform(ClassLoader l, String name, Class<?> c, java.security.ProtectionDomain d, byte[] was) {
                    var methods = watched.get(name);
                    if (methods == null) return null;
                    try {
                        var file = java.lang.classfile.ClassFile.of();
                        var ran = java.lang.constant.ClassDesc.of("DumpMovement$Ran");
                        var takes = java.lang.constant.MethodTypeDesc.ofDescriptor("(Ljava/lang/String;Ljava/lang/Object;)V");
                        return file.transformClass(file.parse(was), (out, part) -> {
                            if (!(part instanceof java.lang.classfile.MethodModel m) || m.code().isEmpty() || !methods.containsKey(m.methodName().stringValue()) || m.flags().has(java.lang.reflect.AccessFlag.SYNTHETIC)) { out.with(part); return; }
                            String what = methods.get(m.methodName().stringValue());
                            out.transformMethod(m, java.lang.classfile.MethodTransform.transformingCode(new java.lang.classfile.CodeTransform() {
                                @Override public void atStart(java.lang.classfile.CodeBuilder b) {
                                    b.ldc(what);
                                    if (m.flags().has(java.lang.reflect.AccessFlag.STATIC)) b.aconst_null(); else b.aload(0);
                                    b.invokestatic(ran, "at", takes);
                                }
                                @Override public void accept(java.lang.classfile.CodeBuilder b, java.lang.classfile.CodeElement e) { b.with(e); }
                            }));
                        });
                    } catch (Throwable e) { e.printStackTrace(); return null; }
                }
            });
        }
    }
    // ---- the table ----

    static final Map<String, Integer> shapes = new LinkedHashMap<>();
    /** In 4096ths where it is one; the few edges that are not are written whole, and hold a point. */
    static String edge(double v, double moved) {
        double r = Math.rint((v - moved) * 4096);
        if (moved == 0 ? r / 4096 == v : Math.abs(r / 4096 + moved - v) < 1e-12) return Long.toString((long) r);
        if (moved != 0) throw new IllegalStateException("a shape's edge is at " + v);
        return Double.toString(v);
    }
    /** A shape as vanilla holds it: the lines it is cut along on each axis, then which of the cells between are filled. */
    static int shape(VoxelShape s, double dx, double dz) {
        StringBuilder o = new StringBuilder();
        if (!s.isEmpty()) {
            for (Direction.Axis a : Direction.Axis.values()) {
                for (double v : s.getCoords(a)) o.append(edge(v, a == Direction.Axis.X ? dx : a == Direction.Axis.Z ? dz : 0)).append(',');
                o.setCharAt(o.length() - 1, '|');
            }
            DiscreteVoxelShape cells = (DiscreteVoxelShape) Vanilla.get(s, VoxelShape.class, "shape");
            for (int x = 0; x < cells.getXSize(); x++) for (int y = 0; y < cells.getYSize(); y++) for (int z = 0; z < cells.getZSize(); z++) o.append(cells.isFull(x, y, z) ? '1' : '0');
        }
        return shapes.computeIfAbsent(o.toString(), k -> shapes.size());
    }
    static VoxelShape still(Class<?> of, String name) { return (VoxelShape) Vanilla.get(null, of, name); }

    static String facts() {
        yard.nx = 0;
        shape(Shapes.empty(), 0, 0);
        shape(Shapes.block(), 0, 0);
        shape(still(ScaffoldingBlock.class, "STABLE_SHAPE"), 0, 0);
        shape(still(ScaffoldingBlock.class, "UNSTABLE_SHAPE_BOTTOM"), 0, 0);
        shape(still(PowderSnowBlock.class, "FALLING_COLLISION_SHAPE"), 0, 0);
        if (shapes.size() != 5) throw new IllegalStateException("five shapes are named by their place");
        var none = EmptyBlockGetter.INSTANCE;
        BlockPos here = new BlockPos(3, 70, 5), there = new BlockPos(-8, 91, 12);
        StringBuilder runs = new StringBuilder();
        Map<String, Integer> alike = new LinkedHashMap<>();
        int last = -1, count = 0, wide = 0;
        for (BlockState s : Block.BLOCK_STATE_REGISTRY) {
            Block b = s.getBlock();
            int f = 0;
            VoxelShape c = s.getCollisionShape(yard, here), d = s.getCollisionShape(yard, there);
            double dx = 0, dz = 0; String sway = "0";
            if (!c.isEmpty() && !(c.toAabbs().equals(d.toAabbs()))) {
                Vec3 by = s.getOffset(none, here);
                if (by.y != 0) throw new IllegalStateException(s + " moves up and down");
                dx = by.x; dz = by.z; sway = edge((Float) Vanilla.call(net.minecraft.world.level.block.state.BlockBehaviour.class, b, "getMaxHorizontalOffset"), 0);
            }
            if (c == Shapes.block()) f |= 1;
            if (s.hasLargeCollisionShape()) f |= 2;
            if (s.isSuffocating(none, here)) f |= 4;
            if (s.is(BlockTags.CLIMBABLE)) f |= 8;
            if (b instanceof TrapDoorBlock && s.getValue(TrapDoorBlock.OPEN)) f |= 16 | s.getValue(TrapDoorBlock.FACING).get2DDataValue() << 5;
            if (s.is(Blocks.LADDER)) f |= 128 | s.getValue(LadderBlock.FACING).get2DDataValue() << 5;
            if (s.is(BlockTags.FENCES)) f |= 256;
            if (s.is(BlockTags.WALLS) || b instanceof FenceGateBlock) f |= 512;
            if (s.blocksMotion()) f |= 1024;
            if (b instanceof IceBlock) f |= 2048;
            if (s.isAir()) f |= 4096;
            for (Direction e : Direction.Plane.HORIZONTAL) if (s.isFaceSturdy(none, here, e)) f |= 8192 << e.get2DDataValue();
            if (s.is(BlockTags.FALL_DAMAGE_RESETTING)) f |= 1 << 17;
            if (s.getRenderShape() == RenderShape.INVISIBLE) f |= 1 << 18;
            if (s.isSolidRender(none, here)) f |= 1 << 19;
            if (s.is(BlockTags.INSIDE_STEP_SOUND_BLOCKS)) f |= 1 << 20;
            if (s.is(BlockTags.COMBINATION_STEP_SOUND_BLOCKS)) f |= 1 << 21;
            if (s.is(BlockTags.CRYSTAL_SOUND_BLOCKS)) f |= 1 << 22;
            if (s.is(BlockTags.FIRE) || s.is(Blocks.LAVA)) f |= 1 << 23;
            int does = b instanceof WebBlock ? 1 : b instanceof SweetBerryBushBlock ? 2 : b instanceof PowderSnowBlock ? 3 : b instanceof HoneyBlock ? 4
                : b instanceof BubbleColumnBlock ? s.getValue(BubbleColumnBlock.DRAG_DOWN) ? 6 : 5 : b instanceof SlimeBlock ? 7 : b instanceof BedBlock ? 8
                : b instanceof ScaffoldingBlock ? s.getValue(ScaffoldingBlock.DISTANCE) != 0 && s.getValue(ScaffoldingBlock.BOTTOM) ? 10 : 9
                : s.is(Blocks.MOVING_PISTON) ? 11 : s.is(Blocks.WATER) ? 12
                : b instanceof HayBlock ? 13 : b instanceof PointedDripstoneBlock && s.getValue(PointedDripstoneBlock.TIP_DIRECTION) == Direction.UP && s.getValue(PointedDripstoneBlock.THICKNESS) == DripstoneThickness.TIP ? 14
                : b instanceof RedStoneOreBlock ? s.getValue(RedStoneOreBlock.LIT) ? 16 : 15 : b instanceof NetherPortalBlock ? 17 : b instanceof LavaCauldronBlock ? 18 : b instanceof EndPortalBlock ? 19 : 0;
            FluidState w = s.getFluidState();
            int fluid = w.isEmpty() ? 0 : (w.is(net.minecraft.tags.FluidTags.WATER) ? 1 : 2) | (w.hasProperty(net.minecraft.world.level.material.FlowingFluid.FALLING) && w.getValue(net.minecraft.world.level.material.FlowingFluid.FALLING) ? 4 : 0) | w.getAmount() << 3;
            int now = alike.computeIfAbsent(shape(c, dx, dz) + "," + f + "," + does + "," + fluid + "," + sway + "," + Float.floatToIntBits(b.getFriction()) + "," + Float.floatToIntBits(b.getSpeedFactor()) + "," + Float.floatToIntBits(b.getJumpFactor()), k -> alike.size());
            if (now == last) count++;
            else { if (last >= 0) runs.append(count).append('*').append(last).append(++wide % 24 == 0 ? '\n' : ' '); last = now; count = 1; }
        }
        runs.append(count).append('*').append(last).append('\n');
        return "/// Written by `tools/dump-movement/run.sh` from vanilla 1.21.1's own code; do not edit by hand.\nnamespace voxel_client\n\n"
            + "/// Every way a block can be to move by: collision shape, `MOVES_*` flags, what it does to who is in or on it, fluid, how far its place\n/// shifts it, then the bits of its friction, speed factor and jump factor.\n"
            + "/// @derived net/minecraft/world/level/block/state/BlockBehaviour & net/minecraft/world/level/block/Block\n"
            + "pub const MOVEMENT_KINDS: str = \"\"\"\n" + String.join("\n", alike.keySet()) + "\n\"\"\"\n\n"
            + "/// Which of those each block state is, in order: how many running, then the line.\n"
            + "/// @derived net/minecraft/world/level/block/Block\n"
            + "pub const MOVEMENT_STATES: str = \"\"\"\n" + runs + "\"\"\"\n\n"
            + "/// One shape to a line: the lines it is cut along on x, y and z in 4096ths of a block (in blocks where it has a point), then its cells, z fastest and x slowest.\n"
            + "/// The first five are nothing, a whole block, scaffolding held up, scaffolding's floor, and powder snow under who falls on it.\n"
            + "/// @derived net/minecraft/world/phys/shapes/VoxelShape\n"
            + "pub const MOVEMENT_SHAPES: str = \"\"\"\n" + String.join("\n", shapes.keySet()) + "\n\"\"\"\n";
    }

    // ---- the questions ----

    static final int MAYFLY = 1, FLYING = 2, ELYTRA = 4, GLIDING = 8, BOOTS = 16, BLIND = 32, SLOW_FALL = 64, DOLPHIN = 128, WEAVING = 256, HOT = 512, USING = 1024, HUNGRY = 2048, SPRINTING = 4096, ALWAYS_FLIES = 8192, AUTO_JUMP = 16384, BORDER = 32768, LACKS = 65536, BURNS = 1 << 17, RAINS = 1 << 18, QUEASY = 1 << 19, BREATHES = 1 << 20, SAFE = 1 << 21;
    static final int UP = 1, DOWN = 2, LEFT = 4, RIGHT = 8, JUMP = 16, SNEAK = 32, SPRINT = 64, LOOKS = 128;

    static long seed;
    static int below(int n) { seed = seed * 6364136223846793005L + 1442695040888963407L; return (int) Long.remainderUnsigned(seed >>> 33, n); }

    static final List<BlockState> all = new ArrayList<>();
    static final List<Block> kinds = new ArrayList<>();
    static final List<Block> odd = List.of(Blocks.WATER, Blocks.WATER, Blocks.LAVA, Blocks.ICE, Blocks.BLUE_ICE, Blocks.SLIME_BLOCK, Blocks.HONEY_BLOCK, Blocks.SOUL_SAND, Blocks.COBWEB, Blocks.LADDER, Blocks.VINE, Blocks.SCAFFOLDING,
        Blocks.POWDER_SNOW, Blocks.BUBBLE_COLUMN, Blocks.OAK_STAIRS, Blocks.STONE_SLAB, Blocks.OAK_FENCE, Blocks.COBBLESTONE_WALL, Blocks.SNOW, Blocks.WHITE_CARPET, Blocks.OAK_TRAPDOOR, Blocks.RED_BED, Blocks.BAMBOO, Blocks.POINTED_DRIPSTONE,
        Blocks.SWEET_BERRY_BUSH, Blocks.STONE, Blocks.OAK_FENCE_GATE, Blocks.CHEST, Blocks.LILY_PAD, Blocks.HOPPER);
    /** Every state of the blocks the list has a rule for. */
    static final List<BlockState> ruled = new ArrayList<>();
    static BlockState any(Random r) { if (r.nextInt(3) == 0) return ruled.get(r.nextInt(ruled.size()));
        if (r.nextInt(3) == 0) return Blocks.STONE.defaultBlockState();
        var states = (r.nextBoolean() ? odd.get(r.nextInt(odd.size())) : kinds.get(r.nextInt(kinds.size()))).getStateDefinition().getPossibleStates();
        return states.get(r.nextInt(states.size()));
    }

    /** The double nearest a cosine, worked out in pairs of doubles. */
    static double nearestCos(double x) {
        double sq = x * x, sqLow = Math.fma(x, x, -sq), hi = 0, lo = 0;
        for (int k = 13; k > 0; k--) {
            double whole = 1 + hi, left = (hi - (whole - 1)) + lo, up = whole * sq, upLow = Math.fma(whole, sq, -up) + (whole * sqLow + left * sq), by = (2 * k - 1) * (2 * k);
            hi = -up / by; lo = -(Math.fma(hi, by, up) + upLow) / by;
        }
        double sum = 1 + hi;
        return sum + ((Math.abs(hi) <= 1 ? hi - (sum - 1) : 1 - (sum - hi)) + lo);
    }
    static int asked, odd_cosines;
    /** Java's own cosine is one bit off the nearest at one pitch in some hundreds, by the processor's rounding: the client's is not, so those are left out and counted. */
    static float plainPitch(float pitch) {
        asked++;
        for (boolean first = true; ; first = false) {
            double x = pitch * (float) (Math.PI / 180.0);
            if (Math.cos(x) == nearestCos(x)) return pitch;
            if (first) odd_cosines++;
            pitch = Math.nextDown(pitch);
        }
    }

    static void ask(DataOutputStream o, Random r, List<BlockState> palette, int ticks, boolean plain, boolean whole) throws Exception {
        var mc = Minecraft.getInstance();
        long from = r.nextLong();
        int nx = 7, ny = 9, nz = 7;
        int far = plain ? 0 : r.nextInt(4);
        int x0 = far == 3 ? r.nextInt(40_000_000) - 20_000_000 : r.nextInt(64) - 32, y0 = r.nextInt(120) - 20, z0 = far == 3 ? r.nextInt(40_000_000) - 20_000_000 : r.nextInt(64) - 32;
        int[] full = new int[ny];
        int busy = r.nextInt(5);
        for (int y = 0; y < ny; y++) full[y] = y == 0 ? 97 : y < 3 ? 10 + r.nextInt(45) : busy == 0 ? r.nextInt(60) : busy == 1 && y == 3 ? 80 : r.nextInt(12);
        if (r.nextInt(6) == 0) for (int y = 1; y < 6; y++) full[y] = 85; // deep in it
        o.writeLong(from); o.writeByte(nx); o.writeByte(ny); o.writeByte(nz); for (int v : full) o.writeByte(v);
        o.writeByte(palette.size()); for (BlockState s : palette) o.writeShort(Block.getId(s));
        o.writeInt(x0); o.writeInt(y0); o.writeInt(z0);
        seed = from;
        yard.x0 = x0; yard.y0 = y0; yard.z0 = z0; yard.nx = nx; yard.ny = ny; yard.nz = nz;
        yard.blocks = new BlockState[nx * ny * nz];
        for (int i = 0, y = 0; y < ny; y++) for (int z = 0; z < nz; z++) for (int x = 0; x < nx; x++, i++)
            yard.blocks[i] = below(100) < full[y] ? palette.get(below(palette.size())) : Blocks.AIR.defaultBlockState();

        int f = 0;
        if (!plain) {
            int kind = r.nextInt(12);
            if (kind == 0) f |= MAYFLY | (r.nextBoolean() ? FLYING : 0) | (r.nextInt(4) == 0 ? ALWAYS_FLIES : 0);
            if (kind == 1 || kind == 2) f |= ELYTRA | (r.nextInt(3) > 0 ? GLIDING : 0);
            for (int b : new int[] { BOOTS, SPRINTING, HOT, AUTO_JUMP }) if (r.nextInt(5) == 0) f |= b;
            for (int b : new int[] { BLIND, SLOW_FALL, DOLPHIN, WEAVING, USING, HUNGRY }) if (r.nextInt(14) == 0) f |= b;
        }
        for (int b : new int[] { BURNS, RAINS, QUEASY, BREATHES, SAFE }) if (!plain && r.nextInt(12) == 0) f |= b;
        if (!plain && r.nextInt(12) == 0) f |= BORDER;
        if (!plain && r.nextInt(12) == 0) f |= LACKS;
        int jump = plain || r.nextInt(8) > 0 ? -1 : r.nextInt(5), lift = plain || r.nextInt(14) > 0 ? -1 : r.nextInt(5);
        boolean strange = !plain && r.nextInt(4) == 0;
        double[] a = { 0.1F, 0.3, 0.6, 0.08, 0.42F, 0, 0, 1, 3, 1, 0, 1 };
        if (strange) a = new double[] { r.nextDouble() * 0.4, r.nextDouble(), r.nextDouble() * 1.6, r.nextDouble() * 0.12, r.nextDouble(), r.nextDouble(), r.nextDouble(), r.nextInt(3) > 0 ? 1 : 0.2 + r.nextDouble() * 2, r.nextDouble() * 12 - 2, r.nextDouble() * 3, r.nextInt(4), r.nextDouble() * 2 };
        else if (!plain && r.nextInt(4) == 0) a[6] = (1 + r.nextInt(3)) / 3.0;
        float wing = strange ? r.nextFloat() * 0.2F : 0.05F;
        double px = x0 + 1 + r.nextDouble() * (nx - 2), py = y0 + (r.nextInt(3) == 0 ? 1 + r.nextInt(5) : 1 + r.nextDouble() * 8), pz = z0 + 1 + r.nextDouble() * (nz - 2);
        double v = r.nextInt(3) == 0 ? 1.2 : 0.2, vx = plain ? 0 : (r.nextDouble() - 0.5) * v, vy = plain ? 0 : (r.nextDouble() - 0.6) * v, vz = plain ? 0 : (r.nextDouble() - 0.5) * v;
        int air = r.nextInt(4) == 0 ? r.nextInt(30) - 19 : 300;
        float fell = r.nextInt(3) == 0 ? r.nextFloat() * 60 : r.nextInt(3) == 0 ? r.nextFloat() * 8 : 0;
        o.writeInt(f); o.writeShort(air); o.writeByte(jump); o.writeByte(lift);
        for (double d : a) o.writeDouble(d);
        o.writeFloat(wing);
        for (double d : new double[] { px, py, pz, vx, vy, vz }) o.writeDouble(d);
        o.writeFloat(fell);

        mc.options.autoJump().set((f & AUTO_JUMP) != 0);
        var border = yard.getWorldBorder();
        border.setCenter(0, 0); border.setSize(5.9999968E7);
        if ((f & BORDER) != 0) {
            border.setCenter(x0 + r.nextDouble() * nx, z0 + r.nextDouble() * nz); border.setSize(1 + r.nextDouble() * 9);
            for (double d : new double[] { border.getMinX(), border.getMinZ(), border.getMaxX(), border.getMaxZ() }) o.writeDouble(d);
        }
        yard.lacks = (f & LACKS) != 0;
        if (yard.lacks) { yard.lackX = x0 + r.nextInt(nx) >> 4; yard.lackZ = z0 + r.nextInt(nz) >> 4; o.writeInt(yard.lackX); o.writeInt(yard.lackZ); }
        Vanilla.set(yard, Level.class, "dimensionTypeRegistration", (f & HOT) != 0 ? nether : overworld);
        Vanilla.set(mode, MultiPlayerGameMode.class, "localPlayerMode", (f & ALWAYS_FLIES) != 0 ? GameType.SPECTATOR : GameType.SURVIVAL);
        var me = new LocalPlayer(mc, yard, connection, new StatsCounter(), new ClientRecipeBook(), false, false) {
            @Override public boolean isSpectator() { return false; }
        };
        me.setId(7);
        me.getRandom().setSeed(from); yard.random.setSeed(from + 1);
        ((List<?>) Vanilla.get(me, LocalPlayer.class, "ambientSoundHandlers")).clear();
        me.setAirSupply(air); me.fallDistance = fell;
        if ((f & BURNS) != 0) me.setSharedFlagOnFire(true);
        yard.rains = (f & RAINS) != 0;
        me.input = new KeyboardInput(mc.options);
        Vanilla.set(mc, Minecraft.class, "player", me); Vanilla.set(mc, Minecraft.class, "cameraEntity", me);
        var had = List.of(Attributes.MOVEMENT_SPEED, Attributes.SNEAKING_SPEED, Attributes.STEP_HEIGHT, Attributes.GRAVITY, Attributes.JUMP_STRENGTH, Attributes.MOVEMENT_EFFICIENCY, Attributes.WATER_MOVEMENT_EFFICIENCY, Attributes.SCALE, Attributes.SAFE_FALL_DISTANCE, Attributes.FALL_DAMAGE_MULTIPLIER, Attributes.OXYGEN_BONUS, Attributes.BURNING_TIME);
        for (int i = 0; i < a.length; i++) me.getAttribute(had.get(i)).setBaseValue(a[i]);
        me.getAbilities().mayfly = (f & MAYFLY) != 0; me.getAbilities().flying = (f & FLYING) != 0; me.getAbilities().setFlyingSpeed(wing);
        if ((f & ELYTRA) != 0) me.getInventory().armor.set(2, new ItemStack(Items.ELYTRA));
        if ((f & BOOTS) != 0) me.getInventory().armor.set(0, new ItemStack(Items.LEATHER_BOOTS));
        if ((f & HUNGRY) != 0) me.getFoodData().setFoodLevel(6);
        if ((f & USING) != 0) Vanilla.set(me, LocalPlayer.class, "startedUsingItem", true);
        var has = me.getActiveEffectsMap();
        if (jump >= 0) has.put(MobEffects.JUMP, new MobEffectInstance(MobEffects.JUMP, -1, jump));
        if (lift >= 0) has.put(MobEffects.LEVITATION, new MobEffectInstance(MobEffects.LEVITATION, -1, lift));
        if ((f & BLIND) != 0) has.put(MobEffects.BLINDNESS, new MobEffectInstance(MobEffects.BLINDNESS, -1));
        if ((f & SLOW_FALL) != 0) has.put(MobEffects.SLOW_FALLING, new MobEffectInstance(MobEffects.SLOW_FALLING, -1));
        if ((f & DOLPHIN) != 0) has.put(MobEffects.DOLPHINS_GRACE, new MobEffectInstance(MobEffects.DOLPHINS_GRACE, -1));
        if ((f & WEAVING) != 0) has.put(MobEffects.WEAVING, new MobEffectInstance(MobEffects.WEAVING, -1));
        if ((f & QUEASY) != 0) has.put(MobEffects.CONFUSION, new MobEffectInstance(MobEffects.CONFUSION, -1));
        if ((f & BREATHES) != 0) has.put(MobEffects.WATER_BREATHING, new MobEffectInstance(MobEffects.WATER_BREATHING, -1));
        me.setPos(px, py, pz); me.setDeltaMovement(vx, vy, vz);
        me.getAbilities().invulnerable = (f & SAFE) != 0;
        if ((f & SPRINTING) != 0) me.setSprinting(true);
        if ((f & GLIDING) != 0) me.startFallFlying();

        float yaw = r.nextFloat() * 360 - 180, pitch = plainPitch(r.nextFloat() * 180 - 90);
        int keys = 0;
        long hash = 0xcbf29ce484222325L;
        var said = new ByteArrayOutputStream(); var s = new DataOutputStream(said);
        told.setLength(0); Ran.now.clear();
        o.writeShort(ticks);
        for (int t = 0; t < ticks; t++) {
            boolean looks = t == 0 || r.nextInt(6) == 0;
            if (t == 0 || r.nextInt(5) == 0) keys = (r.nextInt(4) > 0 ? UP : 0) | (r.nextInt(8) == 0 ? DOWN : 0) | (r.nextInt(5) == 0 ? LEFT : 0) | (r.nextInt(5) == 0 ? RIGHT : 0) | (r.nextInt(3) == 0 ? JUMP : 0) | (r.nextInt(5) == 0 ? SNEAK : 0) | (r.nextInt(3) == 0 ? SPRINT : 0);
            if (looks && t > 0) { yaw += (r.nextFloat() - 0.5F) * 120; pitch = plainPitch(Math.clamp(pitch + (r.nextFloat() - 0.5F) * 60, -89.9F, 90F)); }
            o.writeByte(keys | (looks ? LOOKS : 0));
            if (looks) { o.writeFloat(yaw); o.writeFloat(pitch); }
            var k = mc.options;
            k.keyUp.setDown((keys & UP) != 0); k.keyDown.setDown((keys & DOWN) != 0); k.keyLeft.setDown((keys & LEFT) != 0); k.keyRight.setDown((keys & RIGHT) != 0);
            k.keyJump.setDown((keys & JUMP) != 0); k.keyShift.setDown((keys & SNEAK) != 0); k.keySprint.setDown((keys & SPRINT) != 0);
            me.setYRot(yaw); me.setXRot(pitch);
            me.setOldPosAndRot(); me.tickCount++;
            me.tick();
            Vec3 at = me.position(), d = me.getDeltaMovement();
            int is = (me.onGround() ? 1 : 0) | (me.horizontalCollision ? 2 : 0) | (me.isSprinting() ? 4 : 0) | (me.isSwimming() ? 8 : 0) | (me.isCrouching() ? 16 : 0) | (me.getAbilities().flying ? 32 : 0) | (me.isFallFlying() ? 64 : 0) | (me.isInWater() ? 128 : 0)
                | (me.isUnderWater() ? 256 : 0) | (me.onClimbable() ? 512 : 0) | me.getPose().ordinal() << 10;
            long[] words = { bits(at.x), bits(at.y), bits(at.z), bits(d.x), bits(d.y), bits(d.z), is, Float.floatToIntBits(me.fallDistance) & 0xffffffffL, two(me.bob, me.walkDist), two(me.xBob, me.yBob), two(me.spinningEffectIntensity, me.getSwimAmount(1)), two(me.getWaterVision(), me.getAirSupply()), me.getRemainingFireTicks() + 1000 };
            byte[] gave = told.toString().getBytes(java.nio.charset.StandardCharsets.UTF_8);
            told.setLength(0);
            for (byte c : gave) hash = (hash ^ (c & 255)) * 0x100000001b3L;
            if (whole) { s.writeInt(gave.length); s.write(gave); }
            for (long w : words) { hash = (hash ^ w) * 0x100000001b3L; if (whole) s.writeLong(w); }
        }
        o.writeLong(hash);
        o.writeShort(Ran.now.cardinality()); for (int i = Ran.now.nextSetBit(0); i >= 0; i = Ran.now.nextSetBit(i + 1)) o.writeShort(i);
        o.write(said.toByteArray());
    }
    static long two(float a, float b) { return (long) Float.floatToIntBits(a + 0F) << 32 | Float.floatToIntBits(b + 0F) & 0xffffffffL; }
    /** Nothing tells the two zeroes apart. */
    static long bits(double v) { return Double.doubleToLongBits(v + 0.0); }

    /** Every state of every block among stone, then as many places again of anything beside anything. */
    static void questions(File to, int every, int mixed, int ticks, long from, boolean whole) throws Exception {
        var b = new DataOutputStream(new BufferedOutputStream(new FileOutputStream(to), 1 << 20));
        b.writeInt(0); b.writeByte(whole ? 1 : 0);
        b.writeShort(Ran.rules.size()); for (String rule : Ran.rules) b.writeUTF(rule);
        Random r = new Random(from);
        int n = 0;
        var stone = Blocks.STONE.defaultBlockState();
        for (Block one : kinds) if (Ran.number.keySet().stream().anyMatch(k -> k.startsWith("block " + BuiltInRegistries.BLOCK.getKey(one).getPath() + " "))) { ruled.addAll(one.getStateDefinition().getPossibleStates()); for (int go = 0, goes = mixed < 5000 ? 1 : !(one instanceof BedBlock) && Ran.number.containsKey("block " + BuiltInRegistries.BLOCK.getKey(one).getPath() + " fallOn") ? 1500 : 250; go < goes; go++, n++) ask(b, r, List.of(stone, one.defaultBlockState()), go < 20 ? ticks : 12, false, whole); }
        for (int i = 0; every > 0 && i < all.size(); i += every) { ask(b, r, List.of(stone, all.get(i)), ticks, (i & 1) == 0, whole); n++; }
        for (int i = 0; i < mixed; i++) {
            var palette = new ArrayList<BlockState>(); for (int k = 2 + r.nextInt(6); k > 0; k--) palette.add(any(r));
            ask(b, r, palette, ticks, false, whole); n++;
        }
        b.close();
        try (var f = new RandomAccessFile(to, "rw")) { f.writeInt(n); }
    }

    /** What every place is made from, once the game's own lists are there. */
    static void ready() {
        // The box of a flowing fluid is kept from the first place it is asked at: what it is in one place would hang on every place before.
        for (var fluid : List.of(net.minecraft.world.level.material.Fluids.WATER, net.minecraft.world.level.material.Fluids.FLOWING_WATER)) Vanilla.set(fluid, net.minecraft.world.level.material.FlowingFluid.class, "shapes", new IdentityHashMap<FluidState, VoxelShape>() {
            @Override public VoxelShape computeIfAbsent(FluidState k, java.util.function.Function<? super FluidState, ? extends VoxelShape> how) { return how.apply(k); }
        });
        for (BlockState s : Block.BLOCK_STATE_REGISTRY) all.add(s);
        for (Block b : BuiltInRegistries.BLOCK) kinds.add(b);
    }

    public static void main(String[] args) throws Exception {
        start();
        ready();
        if (args[0].equals("facts")) { Files.writeString(Path.of(args[1]), facts()); System.out.println(shapes.size() + " shapes"); System.exit(0); }
        // answers <file> <every nth state> <mixed places> <ticks> <seed> <whole|hashes>
        boolean kept = args[1].endsWith(".blood");
        File to = kept ? File.createTempFile("asked", ".bin", new File(".")) : new File(args[1]);
        questions(to, Integer.parseInt(args[2]), Integer.parseInt(args[3]), Integer.parseInt(args[4]), Long.parseLong(args[5]), args[6].equals("whole"));
        if (kept) Files.writeString(Path.of(args[1]), "/// Written by `tools/dump-movement/run.sh answers` from vanilla 1.21.1's own player; do not edit by hand.\nnamespace voxel_client\n\n"
            + "/// Made-up places, what the keys did there, and the sum of where vanilla's player was after every tick; `movement_tests.blood` reads it.\n"
            + "/// @derived net/minecraft/client/player/LocalPlayer.tick\npub const MOVEMENT_ANSWERS: str = \"\"\"\n" + Base64.getMimeEncoder(160, new byte[] { 10 }).encodeToString(Files.readAllBytes(to.toPath())) + "\n\"\"\"\n");
        System.out.println(to.length() + " bytes; of " + asked + " pitches " + odd_cosines + " have a cosine Java rounds oddly");
        System.exit(0);
    }
}
