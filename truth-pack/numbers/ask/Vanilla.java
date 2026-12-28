import java.nio.file.*;
import com.mojang.blaze3d.vertex.PoseStack;
import com.mojang.blaze3d.vertex.VertexConsumer;
import java.io.*;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.nio.file.Path;
import java.util.*;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.Executor;
import net.minecraft.SharedConstants;
import net.minecraft.client.Minecraft;
import net.minecraft.client.Options;
import net.minecraft.client.color.block.BlockColors;
import net.minecraft.client.model.geom.EntityModelSet;
import net.minecraft.client.model.geom.ModelLayerLocation;
import net.minecraft.client.model.geom.ModelPart;
import net.minecraft.client.model.geom.PartPose;
import net.minecraft.client.renderer.block.BlockModelShaper;
import net.minecraft.client.renderer.texture.SpriteLoader;
import net.minecraft.client.renderer.texture.TextureAtlas;
import net.minecraft.client.renderer.texture.TextureAtlasSprite;
import net.minecraft.client.resources.ClientPackSource;
import net.minecraft.client.resources.model.BakedModel;
import net.minecraft.client.resources.model.Material;
import net.minecraft.client.resources.model.ModelBakery;
import net.minecraft.client.resources.model.ModelManager;
import net.minecraft.client.resources.model.ModelResourceLocation;
import net.minecraft.core.HolderLookup;
import net.minecraft.data.registries.VanillaRegistries;
import net.minecraft.resources.ResourceLocation;
import net.minecraft.server.Bootstrap;
import net.minecraft.server.packs.PackResources;
import net.minecraft.server.packs.PackType;
import net.minecraft.server.packs.resources.MultiPackResourceManager;
import net.minecraft.server.packs.resources.ResourceManager;
import net.minecraft.util.profiling.InactiveProfiler;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.state.BlockState;
import org.joml.Matrix4f;
import org.joml.Quaternionf;
import sun.misc.Unsafe;

/** Vanilla 1.21.1 in a plain Java process: its registries, resources, sprites and baked models, with no window and no GL. */
final class Vanilla {
    /** A registry's tags as a server sends them, from the same files a server reads. */
    static <T> void bindTags(net.minecraft.core.Registry<T> r) throws IOException {
        Path jar = Path.of(System.getProperty("user.home"), ".mmt/game/1.21.1/client.jar");
        if (System.getenv("MC_GAME") != null) jar = Path.of(System.getenv("MC_GAME"), "client.jar");
        var bound = new HashMap<net.minecraft.tags.TagKey<T>, List<net.minecraft.core.Holder<T>>>();
        try (var files = FileSystems.newFileSystem(jar)) {
            Path dir = files.getPath("/data/minecraft/" + net.minecraft.core.registries.Registries.tagsDirPath(r.key()));
            try (var all = Files.walk(dir)) {
                for (Path p : (Iterable<Path>) all.filter(f -> f.toString().endsWith(".json"))::iterator) {
                    String name = dir.relativize(p).toString().replace(".json", "");
                    var holders = new LinkedHashSet<net.minecraft.core.Holder<T>>();
                    tagged(r, dir, name, holders);
                    bound.put(net.minecraft.tags.TagKey.create(r.key(), net.minecraft.resources.ResourceLocation.withDefaultNamespace(name)), List.copyOf(holders));
                }
            }
        }
        r.bindTags(bound);
    }
    private static <T> void tagged(net.minecraft.core.Registry<T> r, Path dir, String name, Set<net.minecraft.core.Holder<T>> into) throws IOException {
        for (var v : com.google.gson.JsonParser.parseString(Files.readString(dir.resolve(name + ".json"))).getAsJsonObject().getAsJsonArray("values")) {
            String id = v.getAsString();
            if (id.startsWith("#")) tagged(r, dir, id.replaceFirst("#(minecraft:)?", ""), into);
            else into.add(r.getHolder(net.minecraft.resources.ResourceLocation.parse(id)).orElseThrow());
        }
    }

    /** The game itself, that only ever does what it is asked: opening a screen runs no frame. */
    static final class Game extends Minecraft {
        Game() { super(null); }
        @Override public void forceSetScreen(net.minecraft.client.gui.screens.Screen s) { setScreen(s); }
    }

    static final Unsafe UNSAFE;
    static ResourceManager resources;
    static HolderLookup.Provider registries;
    static BlockColors blockColors;
    static Minecraft minecraft;
    static ModelManager models;
    static BlockModelShaper shaper;
    static final Map<ResourceLocation, Map<ResourceLocation, TextureAtlasSprite>> atlases = new HashMap<>();
    static final Map<ResourceLocation, TextureAtlasSprite> missing = new HashMap<>();
    static final Executor HERE = Runnable::run;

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

    static void atlas(String id, String info, int mips) throws Exception { atlas(id, info, mips, SpriteLoader.DEFAULT_METADATA_SECTIONS); }
    /** `told`: what is read of each picture's .mcmeta; the screens' own atlas also reads how a sprite is stretched. */
    static void atlas(String id, String info, int mips, java.util.Collection<net.minecraft.server.packs.metadata.MetadataSectionSerializer<?>> told) throws Exception {
        ResourceLocation where = ResourceLocation.withDefaultNamespace("textures/atlas/" + id + ".png");
        // 16384: any size a real card reports; the stitcher takes the smallest that fits, so sizes and UVs are the game's.
        SpriteLoader.Preparations p = new SpriteLoader(where, 16384, 0, 0)
            .loadAndStitch(resources, ResourceLocation.withDefaultNamespace(info), mips, HERE, told).get();
        p.readyForUpload().get();
        atlases.put(where, p.regions());
        missing.put(where, p.missing());
    }

    static TextureAtlasSprite sprite(Material m) {
        return atlases.get(m.atlasLocation()).getOrDefault(m.texture(), missing.get(m.atlasLocation()));
    }

    /** A server sends the tags on joining; here vanilla's own data pack does, or lava is not lava to the fluid renderer. */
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

    @SuppressWarnings("unchecked")
    static void start() throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        registries = VanillaRegistries.createLookup();
        tags();
        PackResources pack = (PackResources) call(ClientPackSource.class, null, "createVanillaPackSource", Path.of("/nonexistent"));
        resources = new MultiPackResourceManager(PackType.CLIENT_RESOURCES, List.of(pack));

        minecraft = blank(Game.class);
        set(null, Minecraft.class, "instance", minecraft);
        set(minecraft, Minecraft.class, "gameDirectory", new java.io.File("/nonexistent"));
        set(minecraft, Minecraft.class, "resourceManager", resources);
        set(minecraft, Minecraft.class, "options", new Options(minecraft, new java.io.File("/nonexistent")));
        blockColors = BlockColors.createDefault();
        set(minecraft, Minecraft.class, "blockColors", blockColors);
        net.minecraft.world.level.GrassColor.init(net.minecraft.client.resources.LegacyStuffWrapper.getPixels(resources, ResourceLocation.withDefaultNamespace("textures/colormap/grass.png")));
        net.minecraft.world.level.FoliageColor.init(net.minecraft.client.resources.LegacyStuffWrapper.getPixels(resources, ResourceLocation.withDefaultNamespace("textures/colormap/foliage.png")));

        for (Map.Entry<ResourceLocation, ResourceLocation> a : ((Map<ResourceLocation, ResourceLocation>) get(null, ModelManager.class, "VANILLA_ATLASES")).entrySet()) {
            String id = a.getKey().getPath().substring("textures/atlas/".length()).replace(".png", "");
            atlas(id, a.getValue().getPath(), id.equals("blocks") ? 4 : 0);
        }

        var blockModels = (CompletableFuture<Map<ResourceLocation, net.minecraft.client.renderer.block.model.BlockModel>>) call(ModelManager.class, null, "loadBlockModels", resources, HERE);
        var blockStates = (CompletableFuture<Map<ResourceLocation, List<net.minecraft.client.resources.model.BlockStateModelLoader.LoadedJson>>>) call(ModelManager.class, null, "loadBlockStates", resources, HERE);
        ModelBakery bakery = new ModelBakery(blockColors, InactiveProfiler.INSTANCE, blockModels.get(), blockStates.get());
        bakery.bakeModels((where, material) -> sprite(material));
        Map<ModelResourceLocation, BakedModel> baked = bakery.getBakedTopLevelModels();
        models = blank(ModelManager.class);
        set(models, ModelManager.class, "bakedRegistry", baked);
        set(models, ModelManager.class, "missingModel", baked.get(ModelBakery.MISSING_MODEL_VARIANT));
        shaper = new BlockModelShaper(models);
        set(models, ModelManager.class, "blockModelShaper", shaper);
        Map<BlockState, BakedModel> byState = new IdentityHashMap<>();
        for (BlockState s : Block.BLOCK_STATE_REGISTRY) byState.put(s, baked.getOrDefault(BlockModelShaper.stateToModelLocation(s), models.getMissingModel()));
        shaper.replaceCache(byState);
        set(minecraft, Minecraft.class, "modelManager", models);
        net.minecraft.client.renderer.ItemBlockRenderTypes.setFancy(true);
    }
}

/** A pose stack that writes down every move, turn and scale put on it, and the vanilla function that did: how each quad got where it is. */
final class Steps extends PoseStack {
    static final int MOVE = 0, TURN = 1, SCALE = 2, MATRIX = 3, PART = 4;
    record Step(int before, int type, float[] by, String name) {}

    /** The one being drawn with; null when nobody asks how. */
    static Steps now;
    final List<Step> steps = new ArrayList<>();
    private final ArrayDeque<Integer> saved = new ArrayDeque<>();
    int at = -1;
    private boolean inside; // within a step already written down

    /** Which part of which model a ModelPart is: it does not know itself. */
    static final Map<ModelPart, String> PARTS = new IdentityHashMap<>();
    static final class Models extends EntityModelSet {
        @Override public ModelPart bakeLayer(ModelLayerLocation l) {
            ModelPart root = super.bakeLayer(l);
            String layer = l.getModel().getPath() + (l.getLayer().equals("main") ? "" : "#" + l.getLayer());
            name(root, layer, "");
            return root;
        }
        private static void name(ModelPart p, String layer, String path) {
            PARTS.put(p, (path.isEmpty() ? "root" : path) + " of " + layer);
            for (var c : ((Map<String, ModelPart>) Vanilla.get(p, ModelPart.class, "children")).entrySet()) name(c.getValue(), layer, path.isEmpty() ? c.getKey() : path + "/" + c.getKey());
        }
    }

    // The walker that also shows a frame's locals: the first of translateAndRotate's is the part.
    private static final StackWalker WALK;
    private static final java.lang.reflect.Method LOCALS;
    static {
        try {
            Class<?> live = Class.forName("java.lang.LiveStackFrame");
            var get = live.getDeclaredMethod("getStackWalker"); get.setAccessible(true);
            WALK = (StackWalker) get.invoke(null);
            LOCALS = live.getDeclaredMethod("getLocals"); LOCALS.setAccessible(true);
        } catch (ReflectiveOperationException e) { throw new IllegalStateException(e); }
    }

    private void step(int type, float... by) {
        StackWalker.StackFrame f = WALK.walk(s -> s.filter(x -> !x.getClassName().equals("Steps") && !x.getClassName().endsWith(".PoseStack")).findFirst()).orElseThrow();
        if (f.getClassName().equals(ModelPart.class.getName())) {
            if (type != MOVE) return; // its turn and its scale are in the part's own step
            ModelPart p;
            try { p = (ModelPart) ((Object[]) LOCALS.invoke(f))[0]; } catch (ReflectiveOperationException e) { throw new IllegalStateException(e); }
            PartPose i = p.getInitialPose();
            boolean still = p.x == i.x && p.y == i.y && p.z == i.z && p.xRot == i.xRot && p.yRot == i.yRot && p.zRot == i.zRot;
            add(PART, new float[] { p.x, p.y, p.z, p.xRot, p.yRot, p.zRot, p.xScale, p.yScale, p.zScale }, PARTS.getOrDefault(p, "a part") + (still ? ", as its layer defines it" : ", posed"));
            return;
        }
        add(type, by, f.getClassName().replaceAll(".*\\.", "") + "." + f.getMethodName());
    }
    private void add(int type, float[] by, String name) { steps.add(new Step(at, type, by, name)); at = steps.size() - 1; }

    @Override public void translate(float x, float y, float z) { if (!inside) step(MOVE, x, y, z); super.translate(x, y, z); }
    @Override public void scale(float x, float y, float z) { step(SCALE, x, y, z); super.scale(x, y, z); }
    @Override public void mulPose(Quaternionf q) { step(TURN, q.x, q.y, q.z, q.w); super.mulPose(q); }
    @Override public void rotateAround(Quaternionf q, float x, float y, float z) {
        step(MATRIX, new Matrix4f().rotateAround(q, x, y, z).get(new float[16]));
        inside = true; try { super.rotateAround(q, x, y, z); } finally { inside = false; }
    }
    @Override public void mulPose(Matrix4f m) { step(MATRIX, m.get(new float[16])); super.mulPose(m); }
    @Override public void setIdentity() { at = -1; super.setIdentity(); }
    @Override public void pushPose() { if (saved != null) saved.push(at); super.pushPose(); }
    @Override public void popPose() { at = saved.pop(); super.popPose(); }

    /** Something drawn before that can be drawn again. */
    interface Drawn { byte[] draw() throws Exception; byte[] drawn(); }

    // Models are shared, and some poses are only ever added to: each case starts from the models as they were first made.
    private static final Map<ModelPart, float[]> FRESH = new IdentityHashMap<>();
    static void fresh() {
        for (ModelPart p : PARTS.keySet()) {
            float[] f = FRESH.get(p);
            if (f == null) { FRESH.put(p, new float[] { p.x, p.y, p.z, p.xRot, p.yRot, p.zRot, p.xScale, p.yScale, p.zScale, p.visible ? 1 : 0, p.skipDraw ? 1 : 0 }); continue; }
            p.x = f[0]; p.y = f[1]; p.z = f[2]; p.xRot = f[3]; p.yRot = f[4]; p.zRot = f[5]; p.xScale = f[6]; p.yScale = f[7]; p.zScale = f[8]; p.visible = f[9] == 1; p.skipDraw = f[10] == 1;
        }
    }

    private static boolean asking;
    private static List<Integer> under;
    static PoseStack stack() { fresh(); now = asking ? new Steps() : null; return asking ? now : new PoseStack(); }
    static byte[] quads(Drawing d) throws IOException { byte[] b = d.quads(); under = d.under; return b; }

    /** Draws every case once more to write down how: its steps, each after the one it was put on, then the step each quad was drawn under. */
    static void write(java.nio.file.Path to, List<? extends Drawn> cases) throws Exception {
        var body = new ByteArrayOutputStream(); var o = new DataOutputStream(body);
        var names = new LinkedHashMap<String, Integer>();
        asking = true;
        o.writeInt(cases.size());
        for (Drawn c : cases) {
            boolean same = Arrays.equals(c.draw(), c.drawn());
            if (!same) System.out.println("  draws something else when asked how: " + c);
            List<Step> steps = same ? now.steps : List.of();
            o.writeShort(steps.size());
            for (Step s : steps) {
                o.writeShort(s.before); o.writeByte(s.type); o.writeShort(names.computeIfAbsent(s.name, k -> names.size())); o.writeByte(s.by.length);
                for (float f : s.by) o.writeFloat(f);
            }
            o.writeInt(same ? under.size() : 0);
            if (same) for (int q : under) o.writeShort(q);
        }
        asking = false; now = null;
        o.writeShort(names.size());
        for (String n : names.keySet()) o.writeUTF(n);
        AskEntities.write(to, body);
    }
}
