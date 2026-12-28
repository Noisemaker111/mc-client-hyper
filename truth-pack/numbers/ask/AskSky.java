import com.mojang.blaze3d.systems.RenderSystem;
import java.io.*;
import java.nio.file.Path;
import java.util.*;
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

    static final String[] DIMENSIONS = { "overworld", "the_nether", "the_end" };
    static List<Holder<MobEffect>> EFFECTS;

    /** One moment: which dimension and biome, when, what weather, how deep, looking where, through what. */
    record Moment(String about, int dimension, int biome, int time, float rain, float thunder, float y, float yaw, float pitch, int chunks, BlockState in, int effect, boolean bossFog, boolean bossDarkens) {}
    static final List<Moment> moments = new ArrayList<>();
    static int PLAINS;

    static BlockState AIR;
    static final float WEST = 90, EAST = -90;

    static void ask(String about, int dimension, int biome, int time, float rain, float thunder, float y, float yaw, float pitch, int chunks, BlockState in, int effect, boolean fog, boolean dark) {
        moments.add(new Moment(about, dimension, biome, time, rain, thunder, y, yaw, pitch, chunks, in, effect, fog, dark));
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
        Thread other = new Thread(() -> {});

        GameRenderer renderer = Vanilla.blank(GameRenderer.class);
        LightTexture light = Vanilla.blank(LightTexture.class);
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
            Vanilla.set(level, net.minecraft.world.level.Level.class, "biomeManager", new BiomeManager((x, y, z) -> biome, 0));
            level.setDayTime(m.time); level.getLevelData().setGameTime(m.time);
            level.setRainLevel(m.rain); level.setThunderLevel(m.thunder);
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

            o.writeUTF(m.about); o.writeUTF(DIMENSIONS[m.dimension]); o.writeUTF(World.biomes.get(m.biome).key().location().getPath());
            o.writeInt(m.time); o.writeFloat(m.rain); o.writeFloat(m.thunder); o.writeFloat(m.y); o.writeFloat(m.yaw); o.writeFloat(m.pitch); o.writeByte(m.chunks);
            Vec3 sky = level.getSkyColor(eye, 1f), clouds = level.getCloudColor(1f);
            colour(o, sky.x, sky.y, sky.z); colour(o, clouds.x, clouds.y, clouds.z);
            // Its last line clears the screen, which another thread than the drawing one may not: the colour is settled by then.
            Vanilla.set(null, FogRenderer.class, "biomeChangedTime", -1L);
            Vanilla.set(null, RenderSystem.class, "renderThread", other);
            try { FogRenderer.setupColor(camera, 1f, level, m.chunks, dark); throw new IllegalStateException("cleared a screen that is not there"); }
            catch (IllegalStateException e) { if (e.getStackTrace()[0].getClassName().equals("AskSky")) throw e; }
            Vanilla.set(null, RenderSystem.class, "renderThread", Thread.currentThread());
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
            light.updateLightTexture(1f);
            for (int s = 0; s < 16; s++) for (int b = 0; b < 16; b++) { int c = pixels.getPixelRGBA(b, s); o.writeByte(c); o.writeByte(c >> 8); o.writeByte(c >> 16); }
        }
        Path to = Path.of(args[0]);
        AskEntities.write(to.resolve("sky.asked.gz"), asked); AskEntities.write(to.resolve("sky.said.gz"), said);
        System.out.println("sky moments " + moments.size() + ", raw " + said.size());
    }
}
