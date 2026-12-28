import com.mojang.blaze3d.systems.RenderSystem;
import java.io.*;
import java.nio.file.Path;
import java.util.*;
import net.minecraft.client.CloudStatus;
import net.minecraft.client.multiplayer.ClientLevel;
import net.minecraft.client.player.LocalPlayer;
import net.minecraft.client.renderer.*;
import net.minecraft.client.renderer.texture.DynamicTexture;
import net.minecraft.core.*;
import net.minecraft.core.registries.Registries;
import net.minecraft.world.effect.*;
import net.minecraft.world.entity.*;
import net.minecraft.world.level.biome.*;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.dimension.*;
import net.minecraft.world.phys.Vec3;

/** Sky, fog, sun, stars, clouds and the whole light map, for each time, weather, dimension, biome, depth and state of the eye. */
final class AskSky {
    /** Vanilla uploads its light map to the card at the end; here it is only read. */
    static final class Kept extends DynamicTexture {
        Kept() { super(1, 1, false); }
        @Override public void upload() {}
    }
    /** Hands its map to no shader. */
    static final class Lamp extends LightTexture {
        Lamp() { super(null, null); }
        @Override public void turnOnLightLayer() {}
        @Override public void turnOffLightLayer() {}
    }

    static final String[] DIMENSIONS = { "overworld", "the_nether", "the_end" };
    static List<Holder<MobEffect>> EFFECTS;

    /** One moment: which dimension and biome, when, what weather, how deep, looking where, through what. */
    record Moment(String about, int dimension, int biome, int time, float rain, float thunder, float y, float yaw, float pitch, int chunks, BlockState in, int effect, boolean bossFog, boolean bossDarkens, More more) {}
    /** Another biome near: beyond a border `amount` quarts along an axis (how 1 to 3; the eye is in the third), or the one the water turns from,
     * `amount` ms ago (4), or turned to and back from (5). And a lightning flash, its ticks left and how far into this one. */
    record More(int how, int other, int amount, int flash, float partial) {}
    static final More NOTHING = new More(0, 0, 0, 0, 1);
    static final List<Moment> moments = new ArrayList<>();
    static int PLAINS;

    static BlockState AIR;
    static final float WEST = 90, EAST = -90;

    static void ask(String about, int dimension, int biome, int time, float rain, float thunder, float y, float yaw, float pitch, int chunks, BlockState in, int effect, boolean fog, boolean dark) {
        moments.add(new Moment(about, dimension, biome, time, rain, thunder, y, yaw, pitch, chunks, in, effect, fog, dark, NOTHING));
    }
    static void near(String about, int dimension, int biome, int time, float weather, BlockState in, More more) {
        moments.add(new Moment(about, dimension, biome, time, weather, weather, 100, WEST, 0, 12, in, -1, false, false, more));
    }

    static void questions() {
        PLAINS = World.biomeId("plains"); AIR = Blocks.AIR.defaultBlockState();
        EFFECTS = List.of(MobEffects.NIGHT_VISION, MobEffects.BLINDNESS, MobEffects.DARKNESS, MobEffects.FIRE_RESISTANCE);
        TreeSet<Integer> times = new TreeSet<>();
        for (int t = 0; t < 24000; t += 1000) times.add(t);
        for (int t = 11000; t < 14500; t += 250) times.add(t);
        for (int t = 21500; t < 24000; t += 250) times.add(t);
        int[] home = { PLAINS, World.biomeId("nether_wastes"), World.biomeId("the_end") };
        float[][] weathers = { { 0, 0 }, { 0.5f, 0 }, { 1, 0 }, { 1, 1 } };
        for (int d = 0; d < 3; d++) for (int t : times) for (float[] w : weathers) {
            if (d > 0 && w[0] > 0) continue; // no rain where there is no sky
            String weather = w[1] > 0 ? "thunder" : w[0] == 1 ? "rain" : w[0] > 0 ? "rain starting" : "clear";
            for (float yaw : d == 0 && w[1] == 0 && w[0] != 0.5f ? new float[] { WEST, EAST } : new float[] { WEST }) ask(weather, d, home[d], t, w[0], w[1], 100, yaw, 0, 12, AIR, -1, false, false);
        }
        for (int day = 1; day < 8; day++) ask("moon", 0, PLAINS, day * 24000 + 18000, 0, 0, 100, WEST, 0, 12, AIR, -1, false, false);
        for (int b = 0; b < World.biomes.size(); b++) {
            String name = World.biomes.get(b).key().location().getPath();
            int d = List.of("nether_wastes", "soul_sand_valley", "crimson_forest", "warped_forest", "basalt_deltas").contains(name) ? 1 : name.startsWith("end_") || name.equals("the_end") || name.equals("small_end_islands") ? 2 : 0;
            for (int t : new int[] { 6000, 18000 }) {
                ask("biome", d, b, t, 0, 0, 100, WEST, 0, 12, AIR, -1, false, false);
                ask("biome under water", d, b, t, 0, 0, 50, WEST, 0, 12, Blocks.WATER.defaultBlockState(), -1, false, false);
            }
        }
        for (float y : new float[] { 319, 64, 62, 40, 20, 0, -20, -40, -56, -63 }) for (int t : new int[] { 6000, 13000, 18000 }) ask("depth", 0, PLAINS, t, 0, 0, y, WEST, 0, 12, AIR, -1, false, false);
        for (float pitch : new float[] { -80, -30, 30, 80 }) for (int t : new int[] { 6000, 12500, 23000 }) ask("looking up or down", 0, PLAINS, t, 0, 0, 100, WEST, pitch, 12, AIR, -1, false, false);
        BlockState[] eyes = { AIR, Blocks.WATER.defaultBlockState(), Blocks.LAVA.defaultBlockState(), Blocks.POWDER_SNOW.defaultBlockState() };
        String[] in = { "air", "water", "lava", "powder snow" };
        for (int d = 0; d < 3; d++) for (int e = -1; e < EFFECTS.size(); e++) for (int k = 0; k < eyes.length; k++) for (int t : new int[] { 6000, 18000 })
            if (e >= 0 || k > 0) ask("eye in " + in[k] + (e < 0 ? "" : ", " + new String[] { "night vision", "blindness", "darkness", "fire resistance" }[e]), d, home[d], t, 0, 0, 100, WEST, 0, 12, eyes[k], e, false, false);
        for (int d = 0; d < 3; d++) for (int c : new int[] { 2, 4, 8, 10, 16, 24, 32 }) for (int k = 0; k < 2; k++) ask("render distance", d, home[d], 6000, 0, 0, 100, WEST, 0, c, eyes[k], -1, false, false);
        for (int d = 0; d < 3; d++) for (int t : new int[] { 6000, 18000 }) { ask("boss fog", d, home[d], t, 0, 0, 100, WEST, 0, 12, AIR, -1, true, false); ask("boss darkens", d, home[d], t, 0, 0, 100, WEST, 0, 12, AIR, -1, false, true); }
        String[] axes = { "x", "y", "z" };
        for (String other : new String[] { "desert", "snowy_plains", "jungle", "swamp", "soul_sand_valley", "crimson_forest", "warped_forest", "basalt_deltas" }) {
            int b = World.biomeId(other), d = List.of("desert", "snowy_plains", "jungle", "swamp").contains(other) ? 0 : 1;
            for (int axis = 0; axis < 3; axis++) for (int edge : new int[] { -1, 0, 1, 3, 4 }) near("border with " + other + " | from quart " + edge + " along " + axes[axis] + ", the eye in 2", d, home[d], 6000, 0, AIR, new More(axis + 1, b, edge, 0, 1));
            for (int t : new int[] { 12500, 18000 }) near("border with " + other + " | from quart 3 along x, the eye in 2", d, home[d], t, 0, AIR, new More(1, b, 3, 0, 1));
        }
        for (int t : new int[] { 6000, 13000, 18000 }) for (float w : new float[] { 0, 1 }) for (float[] f : new float[][] { { 2, 1 }, { 1, 0.25f }, { 1, 0.5f }, { 1, 0.9f } })
            near("lightning flash | " + (int) f[0] + " ticks left, " + f[1] + " into this one", 0, PLAINS, t, w, AIR, new More(0, 0, 0, (int) f[0], f[1]));
        for (String[] two : new String[][] { { "plains", "swamp" }, { "swamp", "plains" }, { "warm_ocean", "plains" }, { "frozen_ocean", "warm_ocean" }, { "lukewarm_ocean", "cold_ocean" } })
            for (int how = 4; how < 6; how++) for (int ms : new int[] { 0, 500, 1250, 2500, 4000, 5000, 9000 })
                near("eye in water, " + (how == 4 ? two[0] + " turning to " + two[1] : two[1] + " again after 2 s of " + two[0]) + " | " + ms + " ms ago", 0, World.biomeId(two[1]), 6000, 0, Blocks.WATER.defaultBlockState(), new More(how, World.biomeId(two[0]), ms, 0, 1));
    }

    static float fog(String channel) { return Vanilla.UNSAFE.getFloat(Vanilla.UNSAFE.staticFieldBase(Vanilla.field(FogRenderer.class, channel)), Vanilla.UNSAFE.staticFieldOffset(Vanilla.field(FogRenderer.class, channel))); }
    static void colour(DataOutputStream o, double r, double g, double b) throws IOException { o.writeFloat((float) r); o.writeFloat((float) g); o.writeFloat((float) b); }

    /** The corners of a mesh vanilla builds once and draws every frame: where they are is all it holds. */
    static void corners(DataOutputStream o, com.mojang.blaze3d.vertex.MeshData mesh) throws IOException {
        var at = mesh.vertexBuffer().order(java.nio.ByteOrder.nativeOrder());
        int n = mesh.drawState().vertexCount();
        if (at.remaining() != n * 12) throw new IllegalStateException("a sky mesh holds more than positions");
        o.writeInt(n);
        for (int i = 0; i < n * 3; i++) o.writeFloat(at.getFloat());
        mesh.close();
    }

    public static void main(String[] args) throws Exception {
        Vanilla.start();
        Stage first = Stage.start();
        questions();
        var mc = Vanilla.minecraft;
        Class<?> game = net.minecraft.client.Minecraft.class;
        LocalPlayer me = mc.player;
        Vanilla.set(me, LivingEntity.class, "activeEffects", new HashMap<>());
        Vanilla.set(me, LocalPlayer.class, "waterVisionTime", 600); // long enough in it to see
        Vanilla.set(me, LocalPlayer.class, "minecraft", mc);
        var window = Vanilla.blank(com.mojang.blaze3d.platform.Window.class); // only asked for its shape
        for (String side : new String[] { "width", "framebufferWidth" }) Vanilla.set(window, com.mojang.blaze3d.platform.Window.class, side, 1280);
        for (String side : new String[] { "height", "framebufferHeight" }) Vanilla.set(window, com.mojang.blaze3d.platform.Window.class, side, 720);
        Vanilla.set(mc, game, "window", window);
        Vanilla.set(null, RenderSystem.class, "renderThread", Thread.currentThread());

        GameRenderer renderer = Vanilla.blank(GameRenderer.class);
        LightTexture light = Vanilla.blank(Lamp.class);
        var pixels = new com.mojang.blaze3d.platform.NativeImage(16, 16, false);
        Vanilla.set(light, LightTexture.class, "lightPixels", pixels);
        Vanilla.set(light, LightTexture.class, "lightTexture", Vanilla.blank(Kept.class));
        Vanilla.set(light, LightTexture.class, "renderer", renderer);
        Vanilla.set(light, LightTexture.class, "minecraft", mc);

        Stage[] stages = new Stage[3];
        var types = Stage.access.registryOrThrow(Registries.DIMENSION_TYPE);
        var keys = List.of(BuiltinDimensionTypes.OVERWORLD, BuiltinDimensionTypes.NETHER, BuiltinDimensionTypes.END);
        for (int d = 0; d < 3; d++) stages[d] = new Stage(Stage.connection, new ClientLevel.ClientLevelData(net.minecraft.world.Difficulty.NORMAL, false, false), types.getHolderOrThrow(keys.get(d)));
        var biomes = Stage.access.registryOrThrow(Registries.BIOME);
        Vanilla.bindTags(biomes); // some water is foggier by its biome's tag

        var asked = new ByteArrayOutputStream(); var q = new DataOutputStream(asked);
        var said = new ByteArrayOutputStream(); var o = new DataOutputStream(said);
        var tesselator = new com.mojang.blaze3d.vertex.Tesselator();
        for (float y : new float[] { 16, -16 }) corners(o, (com.mojang.blaze3d.vertex.MeshData) Vanilla.call(LevelRenderer.class, null, "buildSkyDisc", tesselator, y));
        corners(o, (com.mojang.blaze3d.vertex.MeshData) Vanilla.call(LevelRenderer.class, Vanilla.blank(LevelRenderer.class), "drawStars", tesselator));
        for (Stage level : stages) for (Direction side : Direction.values()) o.writeFloat(level.getShade(side, true));
        q.writeInt(moments.size()); o.writeInt(moments.size());
        for (Moment m : moments) {
            Stage level = stages[m.dimension];
            Holder<Biome> biome = biomes.getHolderOrThrow(World.biomes.get(m.biome).key());
            More more = m.more;
            Holder<Biome> other = biomes.getHolderOrThrow(World.biomes.get(more.other).key());
            BiomeManager here = new BiomeManager((x, y, z) -> {
                if (more.how < 1 || more.how > 3) return biome;
                int along = more.how == 1 ? x : more.how == 2 ? y - 23 : z; // the eye at 8.5, 100, 8.5 is in quart 2, 25, 2
                return (more.amount > 2 ? along >= more.amount : along <= more.amount) ? other : biome;
            }, 0), there = new BiomeManager((x, y, z) -> other, 0);
            Vanilla.set(level, net.minecraft.world.level.Level.class, "biomeManager", here);
            level.setDayTime(m.time); level.getLevelData().setGameTime(m.time);
            level.setRainLevel(m.rain); level.setThunderLevel(m.thunder);
            level.setSkyFlashTime(more.flash);
            level.everywhere = m.in;
            Vanilla.set(mc, game, "level", level);
            Vanilla.set(me, Entity.class, "level", level);
            Vec3 eye = new Vec3(8.5, m.y, 8.5);
            Vanilla.set(me, Entity.class, "position", eye);
            Vanilla.set(me, Entity.class, "blockPosition", BlockPos.containing(eye));
            me.getActiveEffectsMap().clear();
            Vanilla.set(me, Entity.class, "fluidOnEyes", m.in.getFluidState().isEmpty() ? Set.of() : Set.of(m.in.is(Blocks.WATER) ? net.minecraft.tags.FluidTags.WATER : net.minecraft.tags.FluidTags.LAVA));
            if (m.effect >= 0) {
                var e = new MobEffectInstance(EFFECTS.get(m.effect), 100000, 0);
                Object blend = Vanilla.get(e, MobEffectInstance.class, "blendState"); // on for long enough to have taken hold
                Vanilla.set(blend, blend.getClass(), "factor", 1f); Vanilla.set(blend, blend.getClass(), "factorPreviousFrame", 1f);
                me.getActiveEffectsMap().put(EFFECTS.get(m.effect), e);
            }
            var camera = new net.minecraft.client.Camera();
            Class<?> cam = net.minecraft.client.Camera.class;
            Vanilla.call(cam, camera, "setRotation", m.yaw, m.pitch);
            Vanilla.set(camera, cam, "initialized", true); Vanilla.set(camera, cam, "level", level); Vanilla.set(camera, cam, "entity", me);
            Vanilla.set(camera, cam, "position", eye); Vanilla.set(camera, cam, "blockPosition", new BlockPos.MutableBlockPos(8, net.minecraft.util.Mth.floor(m.y), 8));
            float dark = m.bossDarkens ? 1 : 0;
            Vanilla.set(renderer, GameRenderer.class, "darkenWorldAmount", dark); Vanilla.set(renderer, GameRenderer.class, "darkenWorldAmountO", dark);

            q.writeByte(m.dimension); q.writeByte(m.biome); q.writeInt(m.time); q.writeInt(Float.floatToIntBits(m.rain)); q.writeInt(Float.floatToIntBits(m.thunder));
            q.writeInt(Float.floatToIntBits(m.y)); q.writeInt(Float.floatToIntBits(m.yaw)); q.writeInt(Float.floatToIntBits(m.pitch)); q.writeByte(m.chunks);
            q.writeShort(net.minecraft.world.level.block.Block.getId(m.in)); q.writeByte(m.effect + 1); q.writeByte((m.bossFog ? 1 : 0) | (m.bossDarkens ? 2 : 0));
            q.writeByte(more.how); q.writeByte(more.other); q.writeInt(more.amount); q.writeInt(Float.floatToIntBits(net.minecraft.util.Mth.clamp(more.flash - more.partial, 0, 1)));

            o.writeUTF(m.about); o.writeUTF(DIMENSIONS[m.dimension]); o.writeUTF(World.biomes.get(m.biome).key().location().getPath());
            o.writeInt(m.time); o.writeFloat(m.rain); o.writeFloat(m.thunder); o.writeFloat(m.y); o.writeFloat(m.yaw); o.writeFloat(m.pitch); o.writeByte(m.chunks);
            Vec3 sky = level.getSkyColor(eye, more.partial), clouds = level.getCloudColor(1f);
            colour(o, sky.x, sky.y, sky.z); colour(o, clouds.x, clouds.y, clouds.z);
            Vanilla.set(null, FogRenderer.class, "biomeChangedTime", -1L);
            var clock = net.minecraft.Util.timeSource;
            if (more.how > 3) {
                // Into the water, a second later over the border, and for one that turns back two seconds later over it again.
                int[] at = more.how == 4 ? new int[] { 1000, 2000 } : new int[] { 1000, 2000, 4000 };
                for (int i = 0; i < at.length; i++) {
                    long ns = at[i] * 1_000_000L;
                    net.minecraft.Util.timeSource = () -> ns;
                    Vanilla.set(level, net.minecraft.world.level.Level.class, "biomeManager", (at.length - i) % 2 == 0 ? there : here);
                    FogRenderer.setupColor(camera, more.partial, level, m.chunks, dark);
                }
                long now = (at[at.length - 1] + more.amount) * 1_000_000L;
                net.minecraft.Util.timeSource = () -> now;
            }
            FogRenderer.setupColor(camera, more.partial, level, m.chunks, dark);
            net.minecraft.Util.timeSource = clock;
            colour(o, fog("fogRed"), fog("fogGreen"), fog("fogBlue"));
            o.writeBoolean(level.effects().isFoggyAt(8, 8) || m.bossFog);
            float far = m.chunks * 16;
            boolean foggy = level.effects().isFoggyAt(8, 8) || m.bossFog;
            for (var mode : FogRenderer.FogMode.values()) {
                FogRenderer.setupFog(camera, mode, mode == FogRenderer.FogMode.FOG_SKY ? far : Math.max(far, 32), foggy, 1f);
                o.writeFloat(RenderSystem.getShaderFogStart()); o.writeFloat(RenderSystem.getShaderFogEnd()); o.writeByte(RenderSystem.getShaderFogShape().getIndex());
            }
            float[] sunrise = level.effects().getSunriseColor(level.getTimeOfDay(1f), 1f);
            for (int i = 0; i < 4; i++) o.writeFloat(sunrise == null ? 0 : sunrise[i]);
            o.writeFloat(level.getSunAngle(1f)); o.writeFloat(level.getStarBrightness(1f)); o.writeByte(level.getMoonPhase());
            Vanilla.set(light, LightTexture.class, "updateLightTexture", true);
            light.updateLightTexture(more.partial);
            for (int s = 0; s < 16; s++) for (int b = 0; b < 16; b++) { int c = pixels.getPixelRGBA(b, s); o.writeByte(c); o.writeByte(c >> 8); o.writeByte(c >> 16); }
        }
        Path to = Path.of(args[0]);
        // The last moment's boss, effects and flash are over.
        for (Stage level : stages) level.setSkyFlashTime(0);
        for (String f : new String[] { "darkenWorldAmount", "darkenWorldAmountO" }) Vanilla.set(renderer, GameRenderer.class, f, 0f);
        me.getActiveEffectsMap().clear();
        Vanilla.set(me, Entity.class, "fluidOnEyes", Set.of());
        Weather.ask(to, stages[0], biomes, light, pixels);
        Clouds.ask(to, stages);
        Rainfall.ask(to, stages[0], biomes);
        AskEntities.write(to.resolve("sky.asked.gz"), asked); AskEntities.write(to.resolve("sky.said.gz"), said);
        System.out.println("sky moments " + moments.size() + ", raw " + said.size());
    }
}

/** The curtains of rain and snow around the eye, for each biome, time, strength, height and tick: `LevelRenderer.renderSnowAndRain`. */
final class Weather {
    record Case(String about, int biome, int time, float rain, int ticks, float y, int ground, boolean fancy) { Case(String about, int biome, int time, float rain, int ticks, float y, int ground) { this(about, biome, time, rain, ticks, y, ground, true); } }

    static void ask(Path to, Stage level, net.minecraft.core.Registry<Biome> biomes, LightTexture light, com.mojang.blaze3d.platform.NativeImage pixels) throws Exception {
        List<Case> cases = new ArrayList<>();
        var overworld = net.minecraft.world.level.biome.MultiNoiseBiomeSourceParameterList.Preset.OVERWORLD.usedBiomes().map(biomes::getHolderOrThrow).collect(java.util.stream.Collectors.toSet()); // elsewhere nothing falls
        int plains = World.biomeId("plains"), snowy = World.biomeId("snowy_plains");
        for (int b = 0; b < World.biomes.size(); b++) if (overworld.contains(biomes.getHolderOrThrow(World.biomes.get(b).key()))) for (float y : new float[] { 66.6f, 140.6f }) cases.add(new Case("in each biome", b, 6000, 1, 100, y, (int) y - 1));
        for (int b : new int[] { plains, snowy }) {
            for (int t : new int[] { 0, 12500, 13500, 18000, 23000 }) cases.add(new Case("through the day", b, t, 1, 100, 66.6f, 65));
            for (float r : new float[] { 0.05f, 0.3f, 0.7f }) cases.add(new Case("starting and ending", b, 6000, r, 100, 66.6f, 65));
            for (int n : new int[] { 101, 103, 117, 400, 5000 }) cases.add(new Case("as it falls", b, 6000, 1, n, 66.6f, 65));
            for (int g : new int[] { 40, 58, 63, 67, 70, 74, 80 }) cases.add(new Case("over ground at another height", b, 6000, 1, 100, 66.6f, g));
        }
        // Everything again with fast graphics, which reach half as far.
        for (Case m : List.copyOf(cases)) cases.add(new Case(m.about + ", fast graphics", m.biome, m.time, m.rain, m.ticks, m.y, m.ground, false));
        Class<?> c = LevelRenderer.class;
        LevelRenderer renderer = Vanilla.blank(LevelRenderer.class);
        var mc = Vanilla.minecraft;
        Vanilla.set(renderer, c, "minecraft", mc);
        // As its constructor fills them: each curtain stands across the line to the eye.
        float[] x = new float[1024], z = new float[1024];
        for (int i = 0; i < 32; i++) for (int j = 0; j < 32; j++) { float a = j - 16, b = i - 16, d = net.minecraft.util.Mth.sqrt(a * a + b * b); x[i << 5 | j] = -b / d; z[i << 5 | j] = a / d; }
        Vanilla.set(renderer, c, "rainSizeX", x); Vanilla.set(renderer, c, "rainSizeZ", z);
        var textures = (Map<net.minecraft.resources.ResourceLocation, Object>) Vanilla.get(mc.getTextureManager(), net.minecraft.client.renderer.texture.TextureManager.class, "byPath");
        String[] names = { "RAIN_LOCATION", "SNOW_LOCATION" };
        for (int i = 0; i < 2; i++) {
            var t = Vanilla.blank(net.minecraft.client.renderer.texture.SimpleTexture.class);
            Vanilla.set(t, net.minecraft.client.renderer.texture.AbstractTexture.class, "id", i + 1);
            textures.put((net.minecraft.resources.ResourceLocation) Vanilla.get(null, c, names[i]), t);
        }
        com.mojang.blaze3d.vertex.Tesselator.init();
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "gameRenderer", Vanilla.blank(GameRenderer.class)); // only asked whether it takes a panorama
        var kept = (List<Object[]>) Vanilla.get(null, com.mojang.blaze3d.vertex.BufferUploader.class, "KEPT");
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "level", level);

        var asked = new ByteArrayOutputStream(); var q = new DataOutputStream(asked);
        var said = new ByteArrayOutputStream(); var o = new DataOutputStream(said);
        q.writeInt(cases.size()); o.writeInt(cases.size());
        int curtains = 0;
        for (Case m : cases) {
            Holder<Biome> biome = biomes.getHolderOrThrow(World.biomes.get(m.biome).key());
            Vanilla.set(level, net.minecraft.world.level.Level.class, "biomeManager", new BiomeManager((a, b, d) -> biome, 0));
            level.setDayTime(m.time); level.getLevelData().setGameTime(m.time);
            level.setRainLevel(m.rain); level.setThunderLevel(0); level.everywhere = AskSky.AIR; level.ground = m.ground;
            Vanilla.set(light, LightTexture.class, "updateLightTexture", true);
            light.updateLightTexture(1f);
            Vanilla.set(renderer, c, "ticks", m.ticks);
            Vanilla.set(mc.options.graphicsMode(), net.minecraft.client.OptionInstance.class, "value", m.fancy ? net.minecraft.client.GraphicsStatus.FANCY : net.minecraft.client.GraphicsStatus.FAST);
            kept.clear();
            Vanilla.call(c, renderer, "renderSnowAndRain", light, 0f, 8.3, (double) m.y, 8.6);

            q.writeByte(m.biome); q.writeInt(m.time); q.writeInt(Float.floatToIntBits(m.rain)); q.writeInt(m.ticks); q.writeInt(Float.floatToIntBits(m.y)); q.writeInt(m.ground); q.writeByte(m.fancy ? 1 : 0);
            o.writeUTF(m.about); o.writeUTF(World.biomes.get(m.biome).key().location().getPath()); o.writeInt(m.time); o.writeFloat(m.rain); o.writeInt(m.ticks); o.writeFloat(m.y); o.writeInt(m.ground);
            for (int s = 0; s < 16; s++) for (int b = 0; b < 16; b++) { int p = pixels.getPixelRGBA(b, s); o.writeByte(p); o.writeByte(p >> 8); o.writeByte(p >> 16); }
            var body = new ByteArrayOutputStream(); var w = new DataOutputStream(body);
            int n = 0;
            for (Object[] k : kept) {
                var mesh = (com.mojang.blaze3d.vertex.MeshData) k[0];
                var at = mesh.vertexBuffer().order(java.nio.ByteOrder.nativeOrder());
                int quads = mesh.drawState().vertexCount() / 4;
                if (at.remaining() != quads * 4 * 28) throw new IllegalStateException("a corner of rain is not a particle's");
                for (int i = 0; i < quads; i++, n++) {
                    w.writeByte((Integer) k[1]);
                    for (int v = 0; v < 4; v++) { for (int f = 0; f < 5; f++) w.writeFloat(at.getFloat()); at.getShort(); at.get(); w.writeByte(at.get()); w.writeByte(at.getShort()); w.writeByte(at.getShort()); }
                }
                mesh.close();
            }
            o.writeInt(n); o.write(body.toByteArray());
            curtains += n;
        }
        level.ground = null;
        Vanilla.set(mc.options.graphicsMode(), net.minecraft.client.OptionInstance.class, "value", net.minecraft.client.GraphicsStatus.FANCY);
        AskEntities.write(to.resolve("weather.asked.gz"), asked); AskEntities.write(to.resolve("weather.said.gz"), said);
        System.out.println("weather cases " + cases.size() + ", curtains " + curtains + ", raw " + said.size());
    }
}

/** The clouds' own shape and place, from below, within and above, wherever and whenever one looks: `LevelRenderer.renderClouds`. */
final class Clouds {
    record Case(String about, int dimension, CloudStatus how, double x, double y, double z, int ticks, float partial) {}

    static void ask(Path to, Stage[] levels) throws Exception {
        List<Case> cases = new ArrayList<>();
        for (CloudStatus how : new CloudStatus[] { CloudStatus.FANCY, CloudStatus.FAST }) {
            // The layer is from 192.33 to 196.33; vanilla leaves the top or the bottom out from far enough off.
            for (float y : new float[] { 66.62f, 170, 186, 190, 192.2f, 193, 194.4f, 196, 196.5f, 199, 204, 260 }) cases.add(new Case("from each height", 0, how, 8.3, y, 8.6, 100, 0));
            for (double[] at : new double[][] { { 0.02, 0.02 }, { -8.3, -8.6 }, { -1000.7, 2345.2 }, { 1531.4, -3071.9 }, { 20000.4, -20000.7 } }) cases.add(new Case("from each place", 0, how, at[0], 66.62f, at[1], 100, 0));
            for (int t : new int[] { 0, 1, 399, 400, 12345, 102399, 102400, 5000000 }) cases.add(new Case("as they drift", 0, how, 8.3, 66.62f, 8.6, t, 0.5f));
        }
        cases.add(new Case("where there are none", 1, CloudStatus.FANCY, 8.3, 66.62f, 8.6, 100, 0));
        cases.add(new Case("where there are none", 2, CloudStatus.FANCY, 8.3, 66.62f, 8.6, 100, 0));

        var mc = Vanilla.minecraft;
        var texture = Vanilla.blank(net.minecraft.client.renderer.texture.SimpleTexture.class);
        Vanilla.set(texture, net.minecraft.client.renderer.texture.AbstractTexture.class, "id", 1);
        ((Map<net.minecraft.resources.ResourceLocation, Object>) Vanilla.get(mc.getTextureManager(), net.minecraft.client.renderer.texture.TextureManager.class, "byPath")).put((net.minecraft.resources.ResourceLocation) Vanilla.get(null, LevelRenderer.class, "CLOUDS_LOCATION"), texture);
        var drawn = (List<org.joml.Matrix4f>) Vanilla.get(null, com.mojang.blaze3d.vertex.VertexBuffer.class, "DRAWN");
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "gameRenderer", Vanilla.blank(GameRenderer.class));

        var asked = new ByteArrayOutputStream(); var q = new DataOutputStream(asked);
        var said = new ByteArrayOutputStream(); var o = new DataOutputStream(said);
        q.writeInt(cases.size()); o.writeInt(cases.size());
        int quads = 0;
        for (Case m : cases) {
            Stage level = levels[m.dimension];
            level.setDayTime(6000); level.getLevelData().setGameTime(6000); level.setRainLevel(0); level.setThunderLevel(0);
            var renderer = Vanilla.blank(LevelRenderer.class); // a new one builds them anew
            Vanilla.set(renderer, LevelRenderer.class, "minecraft", mc);
            Vanilla.set(renderer, LevelRenderer.class, "level", level);
            Vanilla.set(renderer, LevelRenderer.class, "ticks", m.ticks);
            Vanilla.set(renderer, LevelRenderer.class, "generateClouds", true);
            Vanilla.set(renderer, LevelRenderer.class, "prevCloudColor", net.minecraft.world.phys.Vec3.ZERO);
            Vanilla.set(mc.options.cloudStatus(), net.minecraft.client.OptionInstance.class, "value", m.how);
            // getCloudsType has none for a view of under four chunks.
            Vanilla.set(mc.options.renderDistance(), net.minecraft.client.OptionInstance.class, "value", 12);
            drawn.clear();
            renderer.renderClouds(new com.mojang.blaze3d.vertex.PoseStack(), new org.joml.Matrix4f(), new org.joml.Matrix4f(), m.partial, m.x, m.y, m.z);

            q.writeByte(m.dimension); q.writeByte(m.how == CloudStatus.FANCY ? 2 : 1);
            for (double d : new double[] { m.x, m.y, m.z }) q.writeInt(Float.floatToIntBits((float) d));
            q.writeInt(m.ticks); q.writeInt(Float.floatToIntBits(m.partial));
            o.writeUTF(m.about); o.writeByte(m.dimension); o.writeByte(m.how == CloudStatus.FANCY ? 2 : 1);
            for (double d : new double[] { m.x, m.y, m.z }) o.writeFloat((float) d);
            o.writeInt(m.ticks); o.writeFloat(m.partial);
            if (drawn.isEmpty()) { o.writeInt(0); continue; }
            // Fancy clouds are drawn twice from the same place, first only how deep they are.
            var mesh = (com.mojang.blaze3d.vertex.MeshData) Vanilla.get(null, com.mojang.blaze3d.vertex.VertexBuffer.class, "mesh");
            var at = mesh.vertexBuffer().order(java.nio.ByteOrder.nativeOrder());
            int corners = mesh.drawState().vertexCount(), size = mesh.drawState().format().getVertexSize();
            if (at.remaining() != corners * size || size != 28) throw new IllegalStateException("a corner of a cloud is not place, picture, colour and side: " + size);
            o.writeInt(corners / 4);
            for (int i = 0; i < corners; i++) {
                int b = at.position() + i * size;
                var p = drawn.getFirst().transformPosition(at.getFloat(b), at.getFloat(b + 4), at.getFloat(b + 8), new org.joml.Vector3f());
                o.writeFloat(p.x); o.writeFloat(p.y); o.writeFloat(p.z); o.writeFloat(at.getFloat(b + 12)); o.writeFloat(at.getFloat(b + 16)); o.writeInt(at.getInt(b + 20)); o.write(at.get(b + 24)); o.write(at.get(b + 25)); o.write(at.get(b + 26));
            }
            mesh.close();
            quads += corners / 4;
        }
        AskEntities.write(to.resolve("clouds.asked.gz"), asked); AskEntities.write(to.resolve("clouds.said.gz"), said);
        System.out.println("cloud cases " + cases.size() + ", quads " + quads + ", raw " + said.size());
    }
}

/** What rain throws up where it lands and how it sounds, tick after tick: `LevelRenderer.tickRain`. */
final class Rainfall {
    /** A run of ticks: the sound of one waits on those before it. */
    record Case(String about, int biome, BlockState floor, int ground, double x, float y, double z, float rain, boolean fancy, net.minecraft.client.ParticleStatus particles, int from, int ticks) {}

    static void ask(Path to, Stage level, net.minecraft.core.Registry<Biome> biomes) throws Exception {
        var ALL = net.minecraft.client.ParticleStatus.ALL;
        int plains = World.biomeId("plains");
        List<Case> cases = new ArrayList<>();
        var stone = Blocks.STONE.defaultBlockState();
        var campfire = Blocks.CAMPFIRE.defaultBlockState();
        for (BlockState floor : new BlockState[] { stone, Blocks.STONE_SLAB.defaultBlockState(), Blocks.OAK_STAIRS.defaultBlockState(), Blocks.OAK_FENCE.defaultBlockState(), Blocks.CHEST.defaultBlockState(), Blocks.HOPPER.defaultBlockState(), Blocks.OAK_LEAVES.defaultBlockState(), Blocks.SNOW.defaultBlockState().setValue(net.minecraft.world.level.block.SnowLayerBlock.LAYERS, 5),
            Blocks.WATER.defaultBlockState(), Blocks.LAVA.defaultBlockState(), Blocks.MAGMA_BLOCK.defaultBlockState(), campfire, campfire.setValue(net.minecraft.world.level.block.CampfireBlock.LIT, false), Blocks.SOUL_CAMPFIRE.defaultBlockState() })
            cases.add(new Case("on each kind of ground", plains, floor, 65, 8.3, 66.62f, 8.6, 1, true, ALL, 100, 2));
        for (int g : new int[] { 50, 56, 57, 66, 67, 68, 69, 76, 77, 80 }) cases.add(new Case("over ground at each height", plains, stone, g, 8.3, 66.62f, 8.6, 1, true, ALL, 100, 12));
        for (float r : new float[] { 0, 0.09f, 0.1f, 0.3f, 0.55f, 0.8f }) cases.add(new Case("starting and ending", plains, stone, 65, 8.3, 66.62f, 8.6, r, true, ALL, 100, 20));
        for (String b : new String[] { "desert", "snowy_plains", "jungle", "windswept_hills" }) cases.add(new Case("in other biomes", World.biomeId(b), stone, 65, 8.3, 66.62f, 8.6, 1, true, ALL, 100, 4));
        cases.add(new Case("where it turns to snow", World.biomeId("windswept_hills"), stone, 160, 8.3, 161.62f, 8.6, 1, true, ALL, 100, 4));
        for (var p : net.minecraft.client.ParticleStatus.values()) for (boolean fancy : new boolean[] { true, false }) cases.add(new Case("with each setting", plains, stone, 65, 8.3, 66.62f, 8.6, 1, fancy, p, 100, 20));
        for (double[] at : new double[][] { { -8.3, -8.6 }, { -1000.7, 2345.2 }, { 20000.4, -20000.7 } }) cases.add(new Case("from each place", plains, stone, 65, at[0], 66.62f, at[1], 1, true, ALL, 100, 4));
        for (int t : new int[] { 0, 1, 7777, 5000000 }) cases.add(new Case("as time goes by", plains, stone, 65, 8.3, 66.62f, 8.6, 1, true, ALL, t, 30));

        var mc = Vanilla.minecraft;
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "level", level);
        Class<?> c = LevelRenderer.class, option = net.minecraft.client.OptionInstance.class;
        var asked = new ByteArrayOutputStream(); var q = new DataOutputStream(asked);
        var said = new ByteArrayOutputStream(); var o = new DataOutputStream(said);
        q.writeInt(cases.size()); o.writeInt(cases.size());
        int drops = 0, sounds = 0;
        for (Case m : cases) {
            Holder<Biome> biome = biomes.getHolderOrThrow(World.biomes.get(m.biome).key());
            Vanilla.set(level, net.minecraft.world.level.Level.class, "biomeManager", new BiomeManager((a, b, d) -> biome, 0));
            level.setRainLevel(m.rain); level.setThunderLevel(0); level.everywhere = AskSky.AIR; level.ground = m.ground; level.floor = m.floor;
            Vanilla.set(mc.options.particles(), option, "value", m.particles);
            Vanilla.set(mc.options.graphicsMode(), option, "value", m.fancy ? net.minecraft.client.GraphicsStatus.FANCY : net.minecraft.client.GraphicsStatus.FAST);
            var camera = new net.minecraft.client.Camera();
            Vanilla.set(camera, net.minecraft.client.Camera.class, "position", new Vec3(m.x, m.y, m.z));
            var renderer = Vanilla.blank(LevelRenderer.class);
            Vanilla.set(renderer, c, "minecraft", mc);

            int state = net.minecraft.world.level.block.Block.getId(m.floor);
            q.writeByte(m.biome); q.writeShort(state); q.writeInt(m.ground); q.writeInt(Float.floatToIntBits((float) m.x)); q.writeInt(Float.floatToIntBits(m.y)); q.writeInt(Float.floatToIntBits((float) m.z));
            q.writeInt(Float.floatToIntBits(m.rain)); q.writeByte(m.fancy ? 1 : 0); q.writeByte(m.particles.getId()); q.writeInt(m.from); q.writeByte(m.ticks);
            o.writeUTF(m.about); o.writeUTF(World.biomes.get(m.biome).key().location().getPath()); o.writeUTF(m.floor.toString().replaceAll("Block\\{minecraft:|\\}", "")); o.writeInt(m.ground); o.writeFloat((float) m.x); o.writeFloat(m.y); o.writeFloat((float) m.z);
            o.writeFloat(m.rain); o.writeBoolean(m.fancy); o.writeUTF(m.particles.name().toLowerCase(Locale.ROOT)); o.writeInt(m.from); o.writeByte(m.ticks);
            for (int t = 0; t < m.ticks; t++) {
                Vanilla.set(renderer, c, "ticks", m.from + t);
                level.fallen = new ArrayList<>();
                renderer.tickRain(camera);
                var thrown = level.fallen.stream().filter(f -> f[0] instanceof net.minecraft.core.particles.ParticleOptions).toList();
                var heard = level.fallen.stream().filter(f -> f[0] instanceof net.minecraft.sounds.SoundEvent).toList();
                o.writeShort(thrown.size());
                for (Object[] f : thrown) { o.writeByte(f[0] == net.minecraft.core.particles.ParticleTypes.SMOKE ? 1 : 0); for (int i = 1; i < 4; i++) o.writeDouble((Double) f[i]); }
                o.writeByte(heard.size());
                for (Object[] f : heard) { o.writeUTF(((net.minecraft.sounds.SoundEvent) f[0]).getLocation().getPath()); for (int i = 1; i < 4; i++) o.writeDouble((Double) f[i]); o.writeFloat((Float) f[4]); o.writeFloat((Float) f[5]); }
                drops += thrown.size(); sounds += heard.size();
            }
        }
        level.fallen = null; level.floor = null; level.ground = null;
        Vanilla.set(mc.options.graphicsMode(), option, "value", net.minecraft.client.GraphicsStatus.FANCY); Vanilla.set(mc.options.particles(), option, "value", ALL);
        AskEntities.write(to.resolve("rainfall.asked.gz"), asked); AskEntities.write(to.resolve("rainfall.said.gz"), said);
        System.out.println("rainfall cases " + cases.size() + ", thrown up " + drops + ", heard " + sounds + ", raw " + said.size());
    }
}

/** What an End portal and a gateway show: windows on a sky that stays put on the screen. Which sides there are, and with which shader, pictures and clock. */
final class Portals {
    public static void main(String[] args) throws Exception {
        Vanilla.start();
        com.mojang.blaze3d.systems.RenderSystem.initRenderThread();
        var level = Stage.start();
        level.around = new HashMap<>();
        var mc = net.minecraft.client.Minecraft.getInstance();
        // The two shaders by name, and every texture by its number: a card would hold them.
        var shaders = new IdentityHashMap<Object, String>();
        for (String[] s : new String[][] { { "rendertypeEndPortalShader", "rendertype_end_portal" }, { "rendertypeEndGatewayShader", "rendertype_end_gateway" } }) {
            var shader = Vanilla.blank(net.minecraft.client.renderer.ShaderInstance.class);
            Vanilla.set(null, net.minecraft.client.renderer.GameRenderer.class, s[0], shader);
            shaders.put(shader, s[1]);
        }
        final class Numbered extends net.minecraft.client.renderer.texture.AbstractTexture {
            Numbered(int n) { id = n; }
            @Override public void load(net.minecraft.server.packs.resources.ResourceManager r) {}
            boolean smooth() { return blur || mipmap; }
        }
        var known = (Map<net.minecraft.resources.ResourceLocation, Object>) Vanilla.get(mc.getTextureManager(), net.minecraft.client.renderer.texture.TextureManager.class, "byPath");
        var places = new ArrayList<net.minecraft.resources.ResourceLocation>(); var textures = new ArrayList<Numbered>();
        for (var l : List.of(net.minecraft.client.renderer.blockentity.TheEndPortalRenderer.END_SKY_LOCATION, net.minecraft.client.renderer.blockentity.TheEndPortalRenderer.END_PORTAL_LOCATION)) {
            var t = new Numbered(100 + places.size()); places.add(l); textures.add(t); known.put(l, t);
        }

        var asks = new ByteArrayOutputStream(); var asked = new DataOutputStream(asks);
        var says = new ByteArrayOutputStream(); var said = new DataOutputStream(says);
        var air = Blocks.AIR.defaultBlockState();
        var stone = Blocks.STONE.defaultBlockState();
        var beside = new LinkedHashMap<String, BlockState>();
        beside.put("nothing", air); beside.put("stone", stone); beside.put("glass", Blocks.GLASS.defaultBlockState()); beside.put("bedrock", Blocks.BEDROCK.defaultBlockState());
        beside.put("a lower slab", Blocks.STONE_SLAB.defaultBlockState()); beside.put("an upper slab", Blocks.STONE_SLAB.defaultBlockState().setValue(net.minecraft.world.level.block.SlabBlock.TYPE, net.minecraft.world.level.block.state.properties.SlabType.TOP));
        beside.put("stairs", Blocks.STONE_STAIRS.defaultBlockState()); beside.put("leaves", Blocks.OAK_LEAVES.defaultBlockState()); beside.put("water", Blocks.WATER.defaultBlockState()); beside.put("snow", Blocks.SNOW.defaultBlockState());
        long[] times = { 0, 1, 777, 12_000, 23_999, 24_000, 1_234_567, 98_765_432_100L };
        float[] partials = { 0, 0.5f, 0.25f, 0.9f };
        float[][] views = { { 8.5f, 68, 4.5f, 0, 40 }, { 8.5f, 62.5f, 12, 180, -35 }, { 3, 66, 8, -90, 5 }, { 13, 65.2f, 13, 135, 0 }, { 8.4f, 66.4f, 8.6f, 77, 80 } };
        int cases = 0;
        for (boolean gateway : new boolean[] { false, true }) {
            var state = (gateway ? Blocks.END_GATEWAY : Blocks.END_PORTAL).defaultBlockState();
            var block = gateway ? new net.minecraft.world.level.block.entity.TheEndGatewayBlockEntity(Stage.AT, state) : new net.minecraft.world.level.block.entity.TheEndPortalBlockEntity(Stage.AT, state);
            block.setLevel(level);
            net.minecraft.client.renderer.blockentity.BlockEntityRenderer renderer = gateway ? new net.minecraft.client.renderer.blockentity.TheEndGatewayRenderer(null) : new net.minecraft.client.renderer.blockentity.TheEndPortalRenderer<>(null);
            var asking = new ArrayList<Object[]>();
            for (int t = 0; t < times.length; t++) for (int v = 0; v < views.length; v++) asking.add(new Object[] { "nothing", times[t], partials[(t + v) % partials.length], v });
            for (String b : beside.keySet()) asking.add(new Object[] { b, 5_000L, 0.5f, 0 });
            for (Object[] a : asking) {
                long time = (Long) a[1]; float partial = (Float) a[2]; float[] view = views[(Integer) a[3]];
                level.around.clear(); level.around.put(Stage.AT, state);
                asked.writeByte(gateway ? 1 : 0); asked.writeLong(time); asked.writeFloat(partial);
                for (float f : view) asked.writeFloat(f);
                asked.writeShort(net.minecraft.world.level.block.Block.getId(beside.get(a[0])));
                for (var d : net.minecraft.core.Direction.values()) level.around.put(Stage.AT.relative(d), beside.get(a[0]));
                said.writeUTF((gateway ? "end_gateway" : "end_portal") + " beside " + a[0] + ", tick " + time + " and " + partial + ", from " + view[0] + " " + view[1] + " " + view[2]);
                com.mojang.blaze3d.systems.RenderSystem.setShaderGameTime(time, partial);
                var shown = new String[1];
                var corners = new ArrayList<float[]>();
                renderer.render(block, partial, new com.mojang.blaze3d.vertex.PoseStack(), (net.minecraft.client.renderer.MultiBufferSource) type -> {
                    // A gateway's beam is asked with the block entities.
                    boolean window = type == net.minecraft.client.renderer.RenderType.endPortal() || type == net.minecraft.client.renderer.RenderType.endGateway();
                    if (window) {
                        type.setupRenderState();
                        shown[0] = shaders.get(com.mojang.blaze3d.systems.RenderSystem.getShader());
                    }
                    return new com.mojang.blaze3d.vertex.VertexConsumer() {
                        public com.mojang.blaze3d.vertex.VertexConsumer addVertex(float x, float y, float z) { if (window) corners.add(new float[] { x, y, z }); return this; }
                        public com.mojang.blaze3d.vertex.VertexConsumer setColor(int r, int g, int b, int c) { return this; }
                        public com.mojang.blaze3d.vertex.VertexConsumer setUv(float u, float v) { return this; }
                        public com.mojang.blaze3d.vertex.VertexConsumer setUv1(int u, int v) { return this; }
                        public com.mojang.blaze3d.vertex.VertexConsumer setUv2(int u, int v) { return this; }
                        public com.mojang.blaze3d.vertex.VertexConsumer setNormal(float x, float y, float z) { return this; }
                    };
                }, 0xF000F0, 0);
                said.writeUTF(shown[0]); said.writeFloat(com.mojang.blaze3d.systems.RenderSystem.getShaderGameTime());
                for (int i = 0; i < 2; i++) {
                    int n = com.mojang.blaze3d.systems.RenderSystem.getShaderTexture(i) - 100;
                    said.writeUTF(places.get(n).getPath()); said.writeByte(textures.get(n).smooth() ? 1 : 0);
                }
                said.writeInt(corners.size() / 4);
                for (float[] c : corners) for (float f : c) said.writeFloat(f);
                cases++;
            }
        }
        var qs = new ByteArrayOutputStream(); new DataOutputStream(qs).writeInt(cases); asks.writeTo(qs);
        var ss = new ByteArrayOutputStream(); new DataOutputStream(ss).writeInt(cases); says.writeTo(ss);
        AskEntities.write(Path.of(args[0], "portals.asked.gz"), qs); AskEntities.write(Path.of(args[0], "portals.said.gz"), ss);
        System.out.println("portals: " + cases + " moments");
    }
}
