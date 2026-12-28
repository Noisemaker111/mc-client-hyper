import com.mojang.blaze3d.vertex.PoseStack;
import com.mojang.blaze3d.vertex.VertexConsumer;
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
import sun.misc.Unsafe;

/** Vanilla 1.21.1 in a plain Java process: its registries, resources, sprites and baked models, with no window and no GL. */
final class Vanilla {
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

    static void atlas(String id, String info, int mips) throws Exception {
        ResourceLocation where = ResourceLocation.withDefaultNamespace("textures/atlas/" + id + ".png");
        // 16384: any size a real card reports; the stitcher takes the smallest that fits, so sizes and UVs are the game's.
        SpriteLoader.Preparations p = new SpriteLoader(where, 16384, 0, 0)
            .loadAndStitch(resources, ResourceLocation.withDefaultNamespace(info), mips, HERE).get();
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

        minecraft = blank(Minecraft.class);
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
