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

/** Vanilla's client level with nothing in it but what is asked about: air, even light, no sound and no particles. */
final class Stage extends ClientLevel {
    static final int SKY = 11, BLOCK = 4;
    static int open = SKY; // the screens are asked under open sky, which needs no telling
    static int torch = BLOCK;
    static final double X = 8.5, Y = 65, Z = 8.5;
    static RegistryAccess.Frozen access;
    static net.minecraft.core.LayeredRegistryAccess<net.minecraft.server.RegistryLayer> joined;
    static ClientPacketListener connection;

    Stage(ClientPacketListener c, ClientLevel.ClientLevelData data, Holder<DimensionType> dimension) {
        super(c, data, Level.OVERWORLD, dimension, 8, 8, () -> InactiveProfiler.INSTANCE, Vanilla.blank(LevelRenderer.class), false, 0L);
    }

    /** The one block that stands in it, when a block entity is asked about. */
    static final BlockPos AT = new BlockPos(8, 65, 8);
    BlockState block = Blocks.AIR.defaultBlockState();
    /** What it stands on, when particles are asked about: fire smokes only over something. */
    static final BlockPos UNDER = AT.below();
    BlockState under = Blocks.AIR.defaultBlockState();
    /** What stands around the block that is asked about, where that matters to it. */
    Map<BlockPos, BlockState> around;
    net.minecraft.world.level.block.entity.BlockEntity held;

    /** What the ground is made of, when what falls on it is asked about, and everything that is then thrown up or heard. */
    BlockState floor;
    List<Object[]> fallen;
    /** Whether it is a real piece of world, whose blocks are put down and change as they do in play; and what has broken in it. */
    boolean real;
    List<Object[]> broken;
    @Override public void addDestroyBlockEffect(BlockPos p, BlockState s) { if (real) broken.add(new Object[] { p, s }); else super.addDestroyBlockEffect(p, s); }
    @Override public BlockState getBlockState(BlockPos p) { return real ? super.getBlockState(p) : around != null ? around.getOrDefault(p, Blocks.AIR.defaultBlockState()) : floor != null ? p.getY() < ground - 1 ? Blocks.STONE.defaultBlockState() : p.getY() < ground ? floor : everywhere : p.equals(AT) ? block : particles && p.equals(UNDER) ? under : everywhere; }
    @Override public net.minecraft.world.level.block.entity.BlockEntity getBlockEntity(BlockPos p) { return real ? super.getBlockEntity(p) : p.equals(AT) ? held : null; }
    /** What fills all of it, when an eye is asked to look through something. */
    BlockState everywhere = Blocks.AIR.defaultBlockState();
    @Override public FluidState getFluidState(BlockPos p) { return real ? super.getFluidState(p) : around != null ? getBlockState(p).getFluidState() : (particles || floor != null ? getBlockState(p) : everywhere).getFluidState(); }
    /** The first free height of every column, when rain is asked about; under it all is ground, over it open sky. */
    Integer ground;
    /** The first free height over what is built, when a beam is asked to look up through it. */
    Integer top;
    @Override public int getHeight(net.minecraft.world.level.levelgen.Heightmap.Types t, int x, int z) { return top != null ? top : ground == null ? super.getHeight(t, x, z) : floor == null || t.isOpaque().test(floor) ? ground : ground - 1; }
    @Override public int getBrightness(LightLayer l, BlockPos p) { return ground != null ? l == LightLayer.SKY ? 15 : 0 : l == LightLayer.SKY ? open : torch; }
    @Override public int getRawBrightness(BlockPos p, int darken) { return Math.max(torch, open - darken); }
    /** Only when particles are what is asked about. */
    boolean particles;
    @Override public void addParticle(ParticleOptions o, double a, double b, double c, double d, double e, double f) { if (fallen != null) fallen.add(new Object[] { o, a, b, c, d, e, f }); if (particles) super.addParticle(o, a, b, c, d, e, f); }
    @Override public void addParticle(ParticleOptions o, boolean z, double a, double b, double c, double d, double e, double f) { if (particles) super.addParticle(o, z, a, b, c, d, e, f); }
    @Override public void addAlwaysVisibleParticle(ParticleOptions o, double a, double b, double c, double d, double e, double f) { if (particles) super.addAlwaysVisibleParticle(o, a, b, c, d, e, f); }
    @Override public void addAlwaysVisibleParticle(ParticleOptions o, boolean z, double a, double b, double c, double d, double e, double f) { if (particles) super.addAlwaysVisibleParticle(o, z, a, b, c, d, e, f); }
    @Override public void playSeededSound(Player p, double x, double y, double z, Holder<SoundEvent> s, SoundSource o, float v, float w, long r) {}
    @Override public void playSeededSound(Player p, Entity e, Holder<SoundEvent> s, SoundSource o, float v, float w, long r) {}
    @Override public void playLocalSound(Entity e, SoundEvent s, SoundSource o, float v, float w) {}
    @Override public void playLocalSound(double x, double y, double z, SoundEvent s, SoundSource o, float v, float w, boolean d) { if (fallen != null) fallen.add(new Object[] { s, x, y, z, v, w, o }); }

    @Override public void sendBlockUpdated(BlockPos p, BlockState a, BlockState b, int flags) {}
    @Override public void setBlocksDirty(BlockPos p, BlockState a, BlockState b) {}
    /** Whoever looks is in it, to whatever asks how far away they stand. */
    @Override public Player getPlayerByUUID(UUID id) { var me = net.minecraft.client.Minecraft.getInstance().player; return me != null && id.equals(me.getUUID()) ? me : super.getPlayerByUUID(id); }
    @Override public boolean shouldTickDeath(Entity e) { return true; }

    /** The level, the connection its packets arrive on and every renderer, as the client has them once it has joined. */
    static Stage start() throws Exception {
        var data = new MultiPackResourceManager(PackType.SERVER_DATA, List.of(ServerPacksSource.createVanillaPackSource()));
        var layers = net.minecraft.server.RegistryLayer.createRegistryAccess();
        var worldgen = RegistryDataLoader.load(data, layers.getAccessForLoading(net.minecraft.server.RegistryLayer.WORLDGEN), RegistryDataLoader.WORLDGEN_REGISTRIES);
        joined = layers.replaceFrom(net.minecraft.server.RegistryLayer.WORLDGEN, worldgen);
        access = joined.compositeAccess();

        var mc = Vanilla.minecraft;
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "gameThread", Thread.currentThread());
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "profiler", InactiveProfiler.INSTANCE);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "userPropertiesFuture", java.util.concurrent.CompletableFuture.completedFuture(com.mojang.authlib.minecraft.UserApiService.OFFLINE_PROPERTIES));
        connection = Vanilla.blank(ClientPacketListener.class);
        Vanilla.set(connection, ClientPacketListener.class, "registryAccess", access);
        Vanilla.set(connection, ClientPacketListener.class, "playerInfoMap", new HashMap<>());
        Vanilla.set(connection, ClientPacketListener.class, "enabledFeatures", net.minecraft.world.flag.FeatureFlags.VANILLA_SET);
        Vanilla.set(connection, ClientPacketListener.class, "potionBrewing", net.minecraft.world.item.alchemy.PotionBrewing.bootstrap(net.minecraft.world.flag.FeatureFlags.VANILLA_SET));
        Vanilla.set(connection, ClientPacketListener.class, "random", net.minecraft.util.RandomSource.create());
        Vanilla.set(connection, ClientPacketListener.class, "scoreboard", new net.minecraft.world.scores.Scoreboard());
        Vanilla.set(connection, ClientCommonPacketListenerImpl.class, "minecraft", mc);
        var levelData = new ClientLevel.ClientLevelData(Difficulty.NORMAL, false, false);
        Stage stage = new Stage(connection, levelData, access.registryOrThrow(Registries.DIMENSION_TYPE).getHolderOrThrow(BuiltinDimensionTypes.OVERWORLD));
        Vanilla.set(connection, ClientPacketListener.class, "level", stage);
        Vanilla.set(connection, ClientPacketListener.class, "levelData", levelData);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "level", stage);
        var me = Vanilla.blank(net.minecraft.client.player.LocalPlayer.class); // whoever looks: only asked for its connection and team
        Vanilla.set(me, net.minecraft.client.player.LocalPlayer.class, "connection", connection);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "player", me);
        Drawing.start(stage);
        return stage;
    }

    void clear() { for (Entity e : List.copyOf((Collection<Entity>) (Collection<?>) toList(entitiesForRendering()))) removeEntity(e.getId(), Entity.RemovalReason.DISCARDED); }
    private static List<Entity> toList(Iterable<Entity> i) { List<Entity> l = new ArrayList<>(); i.forEach(l::add); return l; }
}

/** Vanilla's entity, block entity and item renderers, drawing into a list instead of to GL. */
final class Drawing implements MultiBufferSource {
    static EntityRenderDispatcher entities;
    static BlockEntityRenderDispatcher blockEntities;
    static ItemRenderer items;
    static net.minecraft.client.Camera camera;
    static final Map<ResourceLocation, TextureAtlas> atlases = new HashMap<>();

    static void start(ClientLevel level) throws Exception {
        var mc = Vanilla.minecraft;
        Class<?> c = net.minecraft.client.Minecraft.class;
        Map<ResourceLocation, Object> entries = new HashMap<>();
        var entry = Class.forName("net.minecraft.client.resources.model.AtlasSet$AtlasEntry").getDeclaredConstructor(TextureAtlas.class, ResourceLocation.class);
        entry.setAccessible(true);
        for (var a : Vanilla.atlases.entrySet()) {
            TextureAtlas atlas = Vanilla.blank(TextureAtlas.class);
            Vanilla.set(atlas, TextureAtlas.class, "texturesByName", a.getValue());
            Vanilla.set(atlas, TextureAtlas.class, "missingSprite", Vanilla.missing.get(a.getKey()));
            Vanilla.set(atlas, TextureAtlas.class, "location", a.getKey());
            atlases.put(a.getKey(), atlas);
            entries.put(a.getKey(), entry.newInstance(atlas, a.getKey()));
        }
        AtlasSet set = Vanilla.blank(AtlasSet.class);
        Vanilla.set(set, AtlasSet.class, "atlases", entries);
        Vanilla.set(Vanilla.models, ModelManager.class, "atlases", set);

        var textures = new net.minecraft.client.renderer.texture.TextureManager(Vanilla.resources);
        Vanilla.set(mc, c, "textureManager", textures);
        Vanilla.atlas("paintings", "paintings", 0);
        ResourceLocation paintingsAt = ResourceLocation.withDefaultNamespace("textures/atlas/paintings.png");
        TextureAtlas paintings = Vanilla.blank(TextureAtlas.class);
        Vanilla.set(paintings, TextureAtlas.class, "texturesByName", Vanilla.atlases.get(paintingsAt));
        Vanilla.set(paintings, TextureAtlas.class, "missingSprite", Vanilla.missing.get(paintingsAt));
        Vanilla.set(paintings, TextureAtlas.class, "location", paintingsAt);
        atlases.put(paintingsAt, paintings);
        var paintingTextures = Vanilla.blank(net.minecraft.client.resources.PaintingTextureManager.class);
        Vanilla.set(paintingTextures, net.minecraft.client.resources.TextureAtlasHolder.class, "textureAtlas", paintings);
        Vanilla.set(mc, c, "paintingTextures", paintingTextures);

        var models = new Steps.Models();
        models.onResourceManagerReload(Vanilla.resources);
        Vanilla.set(mc, c, "entityModels", models);
        var font = new net.minecraft.client.gui.Font(id -> null, false);
        Vanilla.set(mc, c, "font", font);
        var itemColors = net.minecraft.client.color.item.ItemColors.createDefault(Vanilla.blockColors);
        BlockRenderDispatcher[] blocks = new BlockRenderDispatcher[1];
        blockEntities = new BlockEntityRenderDispatcher(font, models, () -> blocks[0], () -> items, () -> entities);
        var special = new BlockEntityWithoutLevelRenderer(blockEntities, models);
        special.onResourceManagerReload(Vanilla.resources);
        items = new ItemRenderer(mc, textures, Vanilla.models, itemColors, special);
        items.onResourceManagerReload(Vanilla.resources);
        blocks[0] = new BlockRenderDispatcher(Vanilla.shaper, special, Vanilla.blockColors);
        Vanilla.set(mc, c, "itemRenderer", items);
        Vanilla.set(mc, c, "blockRenderer", blocks[0]);
        Vanilla.set(mc, c, "blockEntityRenderDispatcher", blockEntities);
        entities = new EntityRenderDispatcher(mc, textures, items, blocks[0], font, mc.options, models);
        Vanilla.set(mc, c, "entityRenderDispatcher", entities);
        entities.onResourceManagerReload(Vanilla.resources);
        blockEntities.onResourceManagerReload(Vanilla.resources);
        // Far off, so no name is close enough to be written; what faces the viewer only asks which way that is.
        camera = new net.minecraft.client.Camera();
        Vanilla.call(net.minecraft.client.Camera.class, camera, "setRotation", VIEW_YAW, VIEW_PITCH);
        Vanilla.set(camera, net.minecraft.client.Camera.class, "position", new net.minecraft.world.phys.Vec3(Stage.X, Stage.Y, Stage.Z - 5000));
        Vanilla.set(mc.player, Entity.class, "position", new net.minecraft.world.phys.Vec3(Stage.X, Stage.Y, Stage.Z - 5000));
        Vanilla.set(camera, net.minecraft.client.Camera.class, "entity", mc.player);
        entities.prepare(level, camera, null);
        entities.setRenderShadow(false);
        blockEntities.prepare(level, camera, null);
    }
    static final float VIEW_YAW = 20f, VIEW_PITCH = 10f;

    /** One run of vertices into one render type, and the vanilla code that asked for it. */
    static final class Buffer implements VertexConsumer {
        String type, texture, source;
        VertexFormat.Mode mode;
        final List<float[]> at = new ArrayList<>(); // x y z u v nx ny nz
        final List<int[]> look = new ArrayList<>(); // rgba, overlay u v, light block sky
        final List<Integer> under = new ArrayList<>(); // the step of Steps it was drawn under
        float[] p; int[] l;
        float du, dv; // how far its render type has moved the texture along: a breeze's wind, a wither's armour
        @Override public VertexConsumer addVertex(float x, float y, float z) { p = new float[] { x, y, z, 0, 0, 0, 0, 0 }; l = new int[] { -1, 0, 10, 240, 240 }; at.add(p); look.add(l); under.add(Steps.now == null ? -1 : Steps.now.at); return this; }
        @Override public VertexConsumer setColor(int r, int g, int b, int a) { l[0] = r << 24 | g << 16 | b << 8 | a; return this; }
        @Override public VertexConsumer setUv(float u, float v) { p[3] = u + du; p[4] = v + dv; return this; }
        @Override public VertexConsumer setUv1(int u, int v) { l[1] = u; l[2] = v; return this; }
        @Override public VertexConsumer setUv2(int u, int v) { l[3] = u; l[4] = v; return this; }
        @Override public VertexConsumer setNormal(float x, float y, float z) { p[5] = x; p[6] = y; p[7] = z; return this; }
    }
    final List<Buffer> buffers = new ArrayList<>();

    private static final StackWalker WALK = StackWalker.getInstance();
    @Override public VertexConsumer getBuffer(RenderType t) {
        Buffer b = new Buffer();
        b.type = (String) Vanilla.get(t, RenderStateShard.class, "name");
        b.mode = t.mode();
        b.texture = "";
        if (t.getClass().getSimpleName().equals("CompositeRenderType")) {
            Object texture = Vanilla.get(Vanilla.get(t, t.getClass(), "state"), stateClass(), "textureState");
            if (texture.getClass().getSimpleName().equals("TextureStateShard")) b.texture = ((Optional<ResourceLocation>) Vanilla.get(texture, texture.getClass(), "texture")).map(ResourceLocation::getPath).orElse("");
            var moved = (RenderStateShard) Vanilla.get(Vanilla.get(t, t.getClass(), "state"), stateClass(), "texturingState");
            if (moved.getClass().getSimpleName().equals("OffsetTexturingStateShard")) {
                Vanilla.set(null, com.mojang.blaze3d.systems.RenderSystem.class, "renderThread", Thread.currentThread());
                moved.setupRenderState();
                var by = com.mojang.blaze3d.systems.RenderSystem.getTextureMatrix();
                b.du = by.m30(); b.dv = by.m31();
                moved.clearRenderState();
            }
        }
        b.source = WALK.walk(s -> s.filter(f -> f.getClassName().contains("renderer.entity.") || f.getClassName().contains("renderer.blockentity.") || f.getClassName().contains("BlockEntityWithoutLevel"))
            .filter(f -> !f.getMethodName().contains("lambda") && !f.getClassName().endsWith(".RenderLayer") && !f.getClassName().endsWith(".ItemRenderer")).findFirst().map(f -> f.getClassName().replaceAll(".*\\.", "") + "." + f.getMethodName()).orElse("?"));
        buffers.add(b);
        return b;
    }
    private static Class<?> stateClass() { try { return Class.forName("net.minecraft.client.renderer.RenderType$CompositeState"); } catch (ClassNotFoundException e) { throw new IllegalStateException(e); } }

    static final Map<String, Integer> words = new LinkedHashMap<>();
    static int word(String s) { return words.computeIfAbsent(s, k -> words.size()); }

    /** The step each quad of quads() was drawn under. */
    final List<Integer> under = new ArrayList<>();

    /** Every quad drawn, relative to the stage's middle; triangles are quads with their last corner twice. */
    byte[] quads() throws IOException {
        var body = new ByteArrayOutputStream();
        var o = new DataOutputStream(body);
        int n = 0;
        for (Buffer b : buffers) {
            if (b.at.size() < 3 || b.mode == VertexFormat.Mode.LINES || b.mode == VertexFormat.Mode.LINE_STRIP) continue;
            Map<ResourceLocation, TextureAtlasSprite> sprites = null;
            for (var a : Vanilla.atlases.entrySet()) if (a.getKey().getPath().equals(b.texture)) sprites = a.getValue();
            List<int[]> faces = new ArrayList<>();
            int size = b.at.size();
            switch (b.mode) {
                case QUADS -> { for (int i = 0; i + 3 < size; i += 4) faces.add(new int[] { i, i + 1, i + 2, i + 3 }); }
                case TRIANGLES -> { for (int i = 0; i + 2 < size; i += 3) faces.add(new int[] { i, i + 1, i + 2, i + 2 }); }
                case TRIANGLE_FAN -> { for (int i = 1; i + 1 < size; i++) faces.add(new int[] { 0, i, i + 1, i + 1 }); }
                default -> { for (int i = 0; i + 3 < size; i += 2) faces.add(new int[] { i, i + 1, i + 3, i + 2 }); }
            }
            for (int[] f : faces) {
                String texture = b.texture;
                TextureAtlasSprite sprite = null;
                if (sprites != null) {
                    float u = 0, v = 0;
                    for (int i : f) { u += b.at.get(i)[3] / 4; v += b.at.get(i)[4] / 4; }
                    for (TextureAtlasSprite s : sprites.values()) if (u >= s.getU0() && u <= s.getU1() && v >= s.getV0() && v <= s.getV1()) { sprite = s; break; }
                    texture = sprite == null ? texture : "sprite:" + sprite.contents().name().getPath();
                }
                o.writeShort(word(texture)); o.writeShort(word(b.type)); o.writeShort(word(b.source));
                float[] first = b.at.get(f[0]);
                for (int k = 5; k < 8; k++) o.writeByte(Math.round(Math.clamp(first[k], -1f, 1f) * 127));
                int[] look = b.look.get(f[0]);
                boolean even = true;
                for (int i : f) even &= Arrays.equals(look, b.look.get(i));
                o.writeByte(even ? 1 : 4);
                for (int i = 0; i < (even ? 1 : 4); i++) { int[] l = b.look.get(f[i]); o.writeInt(l[0]); o.writeByte(l[1]); o.writeByte(l[2]); o.writeByte(l[3]); o.writeByte(l[4]); }
                for (int i : f) {
                    float[] p = b.at.get(i);
                    for (int k = 0; k < 3; k++) o.writeInt(Math.round(p[k] * 1024)); // an arrow falls 73 blocks in three seconds
                    float u = p[3], v = p[4];
                    if (sprite != null) { u = (u - sprite.getU0()) / (sprite.getU1() - sprite.getU0()); v = (v - sprite.getV0()) / (sprite.getV1() - sprite.getV0()); }
                    o.writeInt(Math.round(u * 8192)); o.writeInt(Math.round(v * 8192));
                }
                under.add(b.under.get(f[0]));
                n++;
            }
        }
        var all = new ByteArrayOutputStream();
        new DataOutputStream(all).writeInt(n);
        all.write(body.toByteArray());
        return all.toByteArray();
    }
}

/** What a server tells the client about one entity, and what vanilla's client then draws. */
final class AskEntities {
    static final int ID = 77;
    static Stage stage;
    static net.minecraft.network.codec.StreamCodec<ByteBuf, Packet<? super ClientGamePacketListener>> codec;

    static class Case implements Steps.Drawn {
        final EntityType<?> type; final String kind;
        final List<Object> steps = new ArrayList<>(); // a packet's bytes, or how many ticks pass
        final List<Packet<?>> packets = new ArrayList<>();
        int ticks;
        byte[] drawn;
        public byte[] drawn() { return drawn; }
        @Override public String toString() { return type.toShortString() + " " + kind; }
        Case(EntityType<?> type, String kind) { this.type = type; this.kind = kind; }

        void send(Packet<?> p) {
            ByteBuf b = Unpooled.buffer();
            codec.encode(b, (Packet<? super ClientGamePacketListener>) p);
            byte[] raw = new byte[b.readableBytes()];
            b.getBytes(0, raw);
            steps.add(raw);
        }
        void tick(int n) { steps.add(n); ticks += n; }

        /** The client's own handlers take the packets, its own ticks run, its own dispatcher draws. */
        public byte[] draw() throws Exception {
            stage.clear();
            play();
            Entity e = stage.getEntity(ID);
            if (e == null) return null;
            Drawing d = new Drawing();
            show(e, Steps.stack(), d);
            return Steps.quads(d);
        }
        static void show(Entity e, PoseStack pose, Drawing d) { Drawing.entities.render(e, e.getX() - Stage.X, e.getY() - Stage.Y, e.getZ() - Stage.Z, e.getYRot(), 1f, pose, d, Drawing.entities.getPackedLightCoords(e, 1f)); }
        int ticked() { return ID; }
        void play() throws Exception {
            for (Object s : steps) {
                if (s instanceof byte[] raw) {
                    Packet<ClientGamePacketListener> p = (Packet<ClientGamePacketListener>) codec.decode(Unpooled.wrappedBuffer(raw));
                    if (p instanceof ClientboundPlayerInfoUpdatePacket) { listed(); continue; }
                    try { p.handle(Stage.connection); } catch (NullPointerException e) { if (!sound(e)) throw e; }
                    if (p instanceof ClientboundAddEntityPacket) for (var start : RANDOM_STARTS.entrySet()) if (start.getKey().isInstance(stage.getEntity(ID))) Vanilla.set(stage.getEntity(ID), start.getKey(), start.getValue(), start.getKey() == net.minecraft.world.entity.boss.enderdragon.EndCrystal.class ? (Object) 0 : start.getKey() == net.minecraft.world.entity.animal.Squid.class ? (Object) SQUID_SPEED : (Object) 0f);
                } else for (int i = 0; i < (Integer) s; i++) {
                    Entity e = stage.getEntity(ticked());
                    if (e != null) stage.tickNonPassenger(e);
                }
            }
        }
        /** A bee or a minecart hums once it is in the level: there is nothing to hum with here, and it is in the level by then. */
        private static boolean sound(NullPointerException e) { for (var f : e.getStackTrace()) if (f.getMethodName().equals("postAddEntitySoundInstance")) return true; return false; }
    }

    /** A squid waves its arms at 0.1 to 0.2 a tick, by how many entities the game made before it: the middle draw of that. */
    static final float SQUID_SPEED = 1f / 1.5f * 0.2f;
    /** Animations that begin at a random point, begun at none: no two games agree on them. */
    static final Map<Class<?>, String> RANDOM_STARTS = Map.of(net.minecraft.world.entity.animal.Squid.class, "tentacleSpeed", net.minecraft.world.entity.boss.enderdragon.EndCrystal.class, "time", ItemEntity.class, "bobOffs", net.minecraft.world.entity.monster.Guardian.class, "clientSideTailAnimation");

    /** A player in the player list, wearing the skin a player with no skin of their own is given. */
    static void listed() {
        PlayerInfo i = Vanilla.blank(PlayerInfo.class);
        Vanilla.set(i, PlayerInfo.class, "profile", new GameProfile(WHO, "Someone"));
        Vanilla.set(i, PlayerInfo.class, "gameMode", net.minecraft.world.level.GameType.SURVIVAL);
        Vanilla.set(i, PlayerInfo.class, "skinLookup", (java.util.function.Supplier<?>) () -> net.minecraft.client.resources.DefaultPlayerSkin.get(WHO));
        ((Map<UUID, PlayerInfo>) Vanilla.get(Stage.connection, ClientPacketListener.class, "playerInfoMap")).put(WHO, i);
    }

    static final UUID WHO = new UUID(0x1234567812344567L, 0x8123456789abcdefL);

    /** The entity as a server holds it, before anything has been told. */
    static Entity server(EntityType<?> type) {
        Entity e = type == EntityType.PLAYER ? new RemotePlayer(stage, new GameProfile(WHO, "Someone")) : type.create(stage);
        if (e == null) return null;
        e.setId(ID); e.setUUID(WHO);
        e.absMoveTo(Stage.X, Stage.Y, Stage.Z, 30f, 15f);
        e.setYHeadRot(30f); e.setYBodyRot(30f);
        if (e instanceof BlockAttachedEntity || e instanceof HangingEntity) {
            if (!(e instanceof LeashFenceKnotEntity)) Vanilla.call(HangingEntity.class, e, "setDirection", Direction.SOUTH);
        }
        if (e instanceof FallingBlockEntity) Vanilla.set(e, FallingBlockEntity.class, "blockState", Blocks.SAND.defaultBlockState());
        if (e instanceof net.minecraft.world.entity.monster.ZombieVillager z) z.setVillagerData(z.getVillagerData().setProfession(net.minecraft.world.entity.npc.VillagerProfession.NONE)); // it starts with one drawn by lot
        if (e instanceof ItemEntity i) i.setItem(new ItemStack(Items.DIAMOND));
        return e;
    }

    static void pair(Case c, Entity e, List<Pair<EquipmentSlot, ItemStack>> worn) {
        if (e instanceof Player) c.send(playerInfo(e));
        new ServerEntity(null, e, 3, false, p -> {}).sendPairingData(null, p -> { if (!(p instanceof ClientboundUpdateAttributesPacket)) c.send(p); });
        if (!worn.isEmpty()) c.send(new ClientboundSetEquipmentPacket(ID, worn));
    }

    static Packet<?> playerInfo(Entity e) {
        var entry = new ClientboundPlayerInfoUpdatePacket.Entry(WHO, new GameProfile(WHO, "Someone"), true, 0, net.minecraft.world.level.GameType.SURVIVAL, null, null);
        var p = Vanilla.blank(ClientboundPlayerInfoUpdatePacket.class);
        Vanilla.set(p, ClientboundPlayerInfoUpdatePacket.class, "actions", EnumSet.of(ClientboundPlayerInfoUpdatePacket.Action.ADD_PLAYER, ClientboundPlayerInfoUpdatePacket.Action.UPDATE_GAME_MODE));
        Vanilla.set(p, ClientboundPlayerInfoUpdatePacket.class, "entries", List.of(entry));
        return p;
    }

    /** Every value a piece of entity data could sensibly take, by its kind; which of them show, vanilla's drawing decides. */
    static List<Object> values(Object now, EntityDataAccessor<?> a, Entity e) {
        List<Object> v = new ArrayList<>();
        if (now instanceof Boolean b) v.add(!b);
        else if (now instanceof Byte b) { for (int i = 0; i < 8; i++) v.add((byte) (b ^ 1 << i)); for (int i = 1; i < 16; i++) v.add((byte) i); }
        else if (now instanceof Integer) {
            for (int i = -1; i < 14; i++) v.add(i);
            v.addAll(List.of(99, 256, 513, 770, 1027)); // the killer rabbit, and horses with markings
            if (e instanceof net.minecraft.world.entity.animal.TropicalFish) for (var f : net.minecraft.world.entity.animal.TropicalFish.COMMON_VARIANTS) v.add(f.getPackedId());
        }
        else if (now instanceof Float f) v.addAll(List.of(0f, 0.5f, 1f, 2.5f));
        else if (now instanceof Enum<?> n) for (Object x : n.getDeclaringClass().getEnumConstants()) v.add(x);
        else if (now instanceof String && e instanceof net.minecraft.world.entity.animal.MushroomCow) v.add("brown");
        else if (now instanceof Rotations) v.add(new Rotations(20, -35, 50));
        else if (now instanceof net.minecraft.world.entity.npc.VillagerData d) {
            for (var t : BuiltInRegistries.VILLAGER_TYPE) v.add(d.setType(t));
            for (var p : BuiltInRegistries.VILLAGER_PROFESSION) v.add(d.setProfession(p).setLevel(2));
            for (int i = 1; i < 6; i++) v.add(d.setProfession(net.minecraft.world.entity.npc.VillagerProfession.FARMER).setLevel(i));
        }
        else if (now instanceof ItemStack) for (Item i : List.of(Items.DIAMOND, Items.STONE, Items.TORCH, Items.SHIELD, Items.IRON_SWORD, Items.OAK_FENCE)) v.add(new ItemStack(i));
        else if (now instanceof BlockState) for (var b : List.of(Blocks.STONE, Blocks.OAK_STAIRS, Blocks.POPPY, Blocks.GLASS)) v.add(b.defaultBlockState());
        else if (now instanceof Holder<?> h && h.unwrapKey().isPresent()) {
            var registry = Stage.access.registry((ResourceKey) ResourceKey.createRegistryKey(h.unwrapKey().get().registry()));
            if (registry.isPresent()) ((Registry<?>) registry.get()).holders().forEach(v::add);
        }
        else if (now instanceof Optional<?> o && o.isEmpty()) {
            if (a.serializer() == EntityDataSerializers.OPTIONAL_BLOCK_STATE) v.add(Optional.of(Blocks.GRASS_BLOCK.defaultBlockState()));
            if (a.serializer() == EntityDataSerializers.OPTIONAL_BLOCK_POS) v.add(Optional.of(new BlockPos(12, 70, 3)));
        }
        else if (now instanceof org.joml.Vector3f) { v.add(new org.joml.Vector3f(0.5f, 1.5f, 1f)); }
        else if (now instanceof org.joml.Quaternionf) { v.add(new org.joml.Quaternionf().rotationXYZ(0.4f, 0.9f, -0.3f)); }
        return v;
    }

    static ItemStack dyed(Item i, int rgb) { ItemStack s = new ItemStack(i); s.set(DataComponents.DYED_COLOR, new DyedItemColor(rgb, true)); return s; }

    static Map<String, List<Pair<EquipmentSlot, ItemStack>>> outfits() {
        Map<String, List<Pair<EquipmentSlot, ItemStack>>> all = new LinkedHashMap<>();
        for (String m : new String[] { "leather", "chainmail", "iron", "golden", "diamond", "netherite" }) {
            List<Pair<EquipmentSlot, ItemStack>> suit = new ArrayList<>();
            String[] parts = { "boots", "leggings", "chestplate", "helmet" };
            EquipmentSlot[] slots = { EquipmentSlot.FEET, EquipmentSlot.LEGS, EquipmentSlot.CHEST, EquipmentSlot.HEAD };
            for (int i = 0; i < 4; i++) suit.add(Pair.of(slots[i], new ItemStack(item(m + "_" + parts[i]))));
            all.put("wearing " + m, suit);
            if (m.equals("iron")) for (int i = 0; i < 4; i++) all.put("wearing iron " + parts[i], List.of(suit.get(i)));
        }
        all.put("wearing dyed leather", List.of(Pair.of(EquipmentSlot.CHEST, dyed(Items.LEATHER_CHESTPLATE, 0x3366cc))));
        for (Item i : List.of(Items.TURTLE_HELMET, Items.CARVED_PUMPKIN, Items.SKELETON_SKULL, Items.PLAYER_HEAD, Items.CREEPER_HEAD, Items.WHITE_BANNER)) all.put("wearing " + name(i), List.of(Pair.of(EquipmentSlot.HEAD, new ItemStack(i))));
        all.put("wearing elytra", List.of(Pair.of(EquipmentSlot.CHEST, new ItemStack(Items.ELYTRA))));
        for (Item i : List.of(Items.IRON_HORSE_ARMOR, Items.WOLF_ARMOR, Items.RED_CARPET, Items.SADDLE)) all.put("wearing " + name(i), List.of(Pair.of(EquipmentSlot.BODY, new ItemStack(i))));
        for (Item i : List.of(Items.IRON_SWORD, Items.STICK, Items.BOW, Items.CROSSBOW, Items.TRIDENT, Items.SHIELD, Items.STONE, Items.TORCH, Items.APPLE, Items.FISHING_ROD)) all.put("holding " + name(i), List.of(Pair.of(EquipmentSlot.MAINHAND, new ItemStack(i))));
        all.put("holding a shield in the other hand", List.of(Pair.of(EquipmentSlot.OFFHAND, new ItemStack(Items.SHIELD))));
        all.put("holding a torch in the other hand", List.of(Pair.of(EquipmentSlot.OFFHAND, new ItemStack(Items.TORCH))));
        return all;
    }
    static Item item(String id) { return BuiltInRegistries.ITEM.get(ResourceLocation.withDefaultNamespace(id)); }
    static String name(Item i) { return BuiltInRegistries.ITEM.getKey(i).getPath(); }

    static String fieldName(Entity e, int id) {
        for (Class<?> c = e.getClass(); c != null; c = c.getSuperclass()) for (var f : c.getDeclaredFields())
            if (f.getType() == EntityDataAccessor.class && ((EntityDataAccessor<?>) Vanilla.get(null, c, f.getName())).id() == id) return c.getSimpleName() + "." + f.getName();
        return "data " + id;
    }

    static final List<Case> kept = new ArrayList<>();
    static final Map<String, Integer> dropped = new TreeMap<>();
    static final Map<String, Set<String>> droppedFor = new TreeMap<>();
    static void drop(String why, String what) { dropped.merge(why, 1, Integer::sum); droppedFor.computeIfAbsent(why, k -> new TreeSet<>()).add(what); }

    /** Keeps a case when it draws something no kept case of this entity drew, and draws the same every time it is asked. */
    static boolean keep(Case c, Set<String> seen) {
        try {
            byte[] once = null;
            // A horse flicks its tail once in a while: what is seldom otherwise is asked again, what always is has no one answer.
            for (int tries = 0, same = 0; same < (c.ticks > 0 ? 7 : 2); ) {
                byte[] now = c.draw();
                if (now == null || now.length <= 4 && !c.kind.equals("standing")) return false;
                if (once != null && Arrays.equals(once, now)) { same++; continue; }
                if (tries++ == 5) { drop("differs each time it is asked", c.type.toShortString() + " " + c.kind); return false; }
                once = now; same = 0;
            }
            if (!seen.add(Base64.getEncoder().encodeToString(java.security.MessageDigest.getInstance("SHA-1").digest(once)))) return false;
            c.drawn = once;
            kept.add(c);
            return true;
        } catch (Throwable t) {
            Throwable r = t; while (r.getCause() != null) r = r.getCause();
            StackTraceElement[] s = r.getStackTrace();
            drop(r.getClass().getSimpleName() + " " + r.getMessage() + " at " + (s.length > 0 ? s[0] : "?") + (s.length > 1 ? " < " + s[1] : ""), c.type.toShortString() + " " + c.kind);
            return false;
        }
    }

    static Case told(EntityType<?> type, String kind, Consumer<Entity> change, List<Pair<EquipmentSlot, ItemStack>> worn) {
        Entity e = server(type);
        change.accept(e);
        Case c = new Case(type, kind);
        pair(c, e, worn);
        return c;
    }

    public static void main(String[] args) throws Exception {
        Vanilla.start();
        stage = Stage.start();
        codec = (net.minecraft.network.codec.StreamCodec) GameProtocols.CLIENTBOUND_TEMPLATE.bind(RegistryFriendlyByteBuf.decorator(Stage.access)).codec();
        var outfits = outfits();
        for (EntityType<?> type : BuiltInRegistries.ENTITY_TYPE) {
            Entity plain;
            try { plain = server(type); } catch (Throwable t) { drop("cannot be made: " + t, type.toShortString()); continue; }
            if (plain == null || type == EntityType.TEXT_DISPLAY || type == EntityType.FISHING_BOBBER || Drawing.entities.getRenderer(plain) instanceof NoopRenderer) continue;
            Set<String> seen = new HashSet<>();
            if (!keep(told(type, "standing", e -> {}, List.of()), seen)) continue;

            var items = (SynchedEntityData.DataItem<?>[]) Vanilla.get(plain.getEntityData(), SynchedEntityData.class, "itemsById");
            for (var item : items) {
                EntityDataAccessor a = item.getAccessor();
                String name = fieldName(plain, a.id());
                if (name.endsWith("DATA_CUSTOM_NAME_VISIBLE")) continue;
                for (Object v : values(item.getValue(), a, plain)) {
                    Case c;
                    try { c = told(type, name, e -> e.getEntityData().set(a, v, true), List.of()); } catch (Throwable t) { continue; }
                    keep(c, seen);
                }
            }
            if (plain instanceof LivingEntity) for (var o : outfits.entrySet()) keep(told(type, o.getKey(), e -> {}, o.getValue()), seen);

            for (int n : new int[] { 9, 30, 60 }) { Case c = told(type, "after " + n + " ticks", e -> {}, List.of()); c.tick(n); keep(c, seen); }
            if (plain instanceof LivingEntity) {
                for (int n : new int[] { 5, 12 }) {
                    Case c = told(type, "walking", e -> {}, List.of());
                    for (int i = 0; i < n; i++) { c.send(new ClientboundMoveEntityPacket.PosRot(ID, (short) -400, (short) 0, (short) 690, (byte) 21, (byte) 10, true)); c.tick(1); }
                    keep(c, seen);
                }
                Case aside = told(type, "looking aside", e -> {}, List.of());
                Entity turned = server(type); aside.send(new ClientboundRotateHeadPacket(turned, (byte) 40)); aside.tick(12); keep(aside, seen);
                Case hurt = told(type, "hurt", e -> {}, List.of()); hurt.send(new ClientboundHurtAnimationPacket(ID, 0f)); hurt.tick(2); keep(hurt, seen);
                Case swing = told(type, "swinging its arm", e -> {}, List.of()); swing.send(new ClientboundAnimatePacket(plain, 0)); swing.tick(3); keep(swing, seen);
                // An event shows when the same ticks without it draw something else.
                Case still = told(type, "still", e -> {}, List.of()); still.tick(4);
                try { byte[] b = still.draw(); if (b != null) seen.add(Base64.getEncoder().encodeToString(java.security.MessageDigest.getInstance("SHA-1").digest(b))); } catch (Throwable t) { /* told of above */ }
                for (int event = 1; event < 70; event++) {
                    if (event == 21 || event == 35 || event == 63) continue; // sounds and a totem's particles, not the entity
                    Case c = told(type, "event " + event, e -> {}, List.of()); c.send(new ClientboundEntityEventPacket(plain, (byte) event)); c.tick(4); keep(c, seen);
                }
            }
        }

        var asked = new ByteArrayOutputStream(); var q = new DataOutputStream(asked);
        var said = new ByteArrayOutputStream(); var o = new DataOutputStream(said);
        ByteBuf registry = Unpooled.buffer();
        List<net.minecraft.core.RegistrySynchronization.PackedRegistryEntry> paintings = new ArrayList<>();
        Stage.access.registryOrThrow(Registries.PAINTING_VARIANT).holders().forEach(h -> paintings.add(new net.minecraft.core.RegistrySynchronization.PackedRegistryEntry(h.key().location(), Optional.empty())));
        net.minecraft.network.protocol.configuration.ClientboundRegistryDataPacket.STREAM_CODEC.encode(new net.minecraft.network.FriendlyByteBuf(registry), new net.minecraft.network.protocol.configuration.ClientboundRegistryDataPacket(Registries.PAINTING_VARIANT, paintings));
        q.writeInt(registry.readableBytes()); registry.readBytes(q, registry.readableBytes());
        q.writeByte(Stage.SKY); q.writeByte(Stage.BLOCK); q.writeInt(Float.floatToIntBits(Drawing.VIEW_YAW)); q.writeInt(Float.floatToIntBits(Drawing.VIEW_PITCH));
        q.writeInt(kept.size()); o.writeInt(kept.size());
        long drawn = 0;
        for (Case c : kept) {
            q.writeShort(c.steps.size());
            for (Object s : c.steps) if (s instanceof byte[] raw) { q.writeByte(0); q.writeInt(raw.length); q.write(raw); } else { q.writeByte(1); q.writeInt((Integer) s); }
            o.writeUTF(c.type.toShortString()); o.writeUTF(c.kind); o.writeUTF(Drawing.entities.getRenderer(server(c.type)).getClass().getSimpleName());
            o.write(c.drawn);
            drawn += new DataInputStream(new ByteArrayInputStream(c.drawn)).readInt();
        }
        o.writeShort(Drawing.words.size());
        for (String w : Drawing.words.keySet()) o.writeUTF(w);
        Path to = Path.of(args[0]);
        write(to.resolve("entities.asked.gz"), asked); write(to.resolve("entities.said.gz"), said);
        Steps.write(to.resolve("entities.how.gz"), kept);
        BlockEntities.ask(to);
        for (var d : dropped.entrySet()) System.out.println("  not asked, " + d.getValue() + ": " + d.getKey() + ": " + String.join(", ", droppedFor.get(d.getKey())));
        System.out.println("entity cases " + kept.size() + " of " + kept.stream().map(c -> c.type).distinct().count() + " kinds, quads " + drawn + ", raw " + said.size());
    }

    static void write(Path p, ByteArrayOutputStream b) throws IOException {
        try (var g = new GZIPOutputStream(Files.newOutputStream(p)) {{ def.setLevel(9); }}) { b.writeTo(g); }
    }
}

/** The few entities that need more than their own packets to be drawn: writing in the air, lightning, and a fishing line with whoever holds it. */
final class Figures {
    static final int ANGLER = 78;
    /** `me`: the viewer holds the rod. `seed`: how a bolt forks. */
    static final class Figure extends AskEntities.Case {
        long seed; boolean me, off; float fov = 70, swing, yaw = Drawing.VIEW_YAW, pitch = Drawing.VIEW_PITCH; float[] line = {};
        Figure(EntityType<?> type, String kind) { super(type, kind); }
        /** A hook would fly on: only whoever threw it moves. */
        @Override int ticked() { return type == EntityType.FISHING_BOBBER ? ANGLER : AskEntities.ID; }
        @Override public byte[] draw() throws Exception {
            Stage stage = AskEntities.stage;
            stage.clear();
            var mine = AskItems.me;
            if (me) {
                Vanilla.set(mine, Entity.class, "removalReason", null); // it is out of the level between two questions
                stage.addEntity(mine);
                mine.setPos(Stage.X, Stage.Y, Stage.Z); mine.setOldPosAndRot(); mine.attackAnim = mine.oAttackAnim = swing;
                mine.getInventory().selected = 0; mine.getInventory().items.set(0, off ? ItemStack.EMPTY : new ItemStack(Items.FISHING_ROD)); mine.getInventory().offhand.set(0, off ? new ItemStack(Items.FISHING_ROD) : ItemStack.EMPTY);
            }
            Vanilla.set(Vanilla.minecraft.options.fov(), net.minecraft.client.OptionInstance.class, "value", (int) fov);
            Vanilla.call(net.minecraft.client.Camera.class, Drawing.camera, "setRotation", yaw, pitch);
            play();
            Drawing d = new Drawing();
            PoseStack pose = Steps.stack();
            for (int id : new int[] { ANGLER, AskEntities.ID }) {
                Entity e = stage.getEntity(id);
                if (e instanceof LightningBolt b) b.seed = seed;
                if (e != null) show(e, pose, d);
            }
            for (var b : d.buffers) if (b.mode == VertexFormat.Mode.LINE_STRIP) {
                line = new float[b.at.size() * 3];
                for (int i = 0; i < b.at.size(); i++) System.arraycopy(b.at.get(i), 0, line, i * 3, 3);
            }
            return Steps.quads(d);
        }
    }
    static final List<Figure> kept = new ArrayList<>();
    static void keep(Figure f) throws Exception {
        f.drawn = f.draw();
        if (!Arrays.equals(f.drawn, f.draw())) throw new IllegalStateException(f + " is drawn differently each time");
        kept.add(f);
    }

    @SuppressWarnings("unchecked")
    static <T> void set(Entity e, Class<?> of, String field, T to) { e.getEntityData().set((EntityDataAccessor<T>) Vanilla.get(null, of, field), to); }
    static final Class<?> WORDS = Display.TextDisplay.class;
    static net.minecraft.network.chat.MutableComponent say(String s) { return net.minecraft.network.chat.Component.literal(s); }

    static Figure text(String kind, net.minecraft.network.chat.Component words, Consumer<Entity> change) {
        Entity e = AskEntities.server(EntityType.TEXT_DISPLAY);
        set(e, WORDS, "DATA_TEXT_ID", words);
        change.accept(e);
        Figure f = new Figure(EntityType.TEXT_DISPLAY, kind);
        AskEntities.pair(f, e, List.of());
        return f;
    }
    /** Something about it changes once it is seen, in so many ticks, and is looked at between. */
    static Figure changing(String kind, net.minecraft.network.chat.Component words, Consumer<Entity> before, Consumer<Entity> after, int over, int at) {
        Entity e = AskEntities.server(EntityType.TEXT_DISPLAY);
        set(e, WORDS, "DATA_TEXT_ID", words); before.accept(e);
        Figure f = new Figure(EntityType.TEXT_DISPLAY, kind);
        AskEntities.pair(f, e, List.of());
        f.tick(3);
        e.getEntityData().packDirty();
        set(e, Display.class, "DATA_TRANSFORMATION_INTERPOLATION_DURATION_ID", over);
        e.getEntityData().set((EntityDataAccessor<Integer>) Vanilla.get(null, Display.class, "DATA_TRANSFORMATION_INTERPOLATION_START_DELTA_TICKS_ID"), 0, true);
        after.accept(e);
        f.send(new ClientboundSetEntityDataPacket(AskEntities.ID, e.getEntityData().packDirty()));
        f.tick(at);
        return f;
    }

    static void texts() throws Exception {
        var hello = say("Hello, world");
        var several = say("The first line\nthe second, which is longer\n\nand the last");
        var tale = say("Once upon a time a creeper walked into a village and nobody knew what it was looking for until the next morning came.");
        var asked = new ArrayList<Figure>();
        Consumer<Entity> plain = e -> {};
        asked.add(text("standing", hello, plain));
        asked.add(text("several lines", several, plain));
        asked.add(text("too long for one line", tale, plain));
        asked.add(text("one word longer than a line", say("w".repeat(70)), plain));
        asked.add(text("a letter", say("i"), plain));
        asked.add(text("nothing", say(""), plain));
        asked.add(text("letters of other alphabets", say("Caf\u00e9 \u00fcber \u2603 \u0416"), plain));
        for (int w : new int[] { 1, 40, 80, 120, 1000 }) asked.add(text("lines " + w + " wide", tale, e -> set(e, WORDS, "DATA_LINE_WIDTH_ID", w)));
        for (int flags = 1; flags < 32; flags++) { int f = flags; asked.add(text("style " + ((f & 1) != 0 ? "shadow " : "") + ((f & 2) != 0 ? "see-through " : "") + ((f & 4) != 0 ? "default background " : "") + ((f & 8) != 0 ? "left " : "") + ((f & 16) != 0 ? "right " : ""), several, e -> set(e, WORDS, "DATA_STYLE_FLAGS_ID", (byte) f))); }
        for (int o : new int[] { 0, 3, 4, 26, 27, 100, 127, 128, 200, 254 }) asked.add(text("opacity " + o, hello, e -> set(e, WORDS, "DATA_TEXT_OPACITY_ID", (byte) o)));
        for (int c : new int[] { 0, 0xff000000, 0x80ff0000, 0xff33cc66, 0x01ffffff, 0x1a0000ff, 0x00ffffff }) asked.add(text("background " + Integer.toHexString(c), hello, e -> set(e, WORDS, "DATA_BACKGROUND_COLOR_ID", c)));
        for (int b = 0; b < 4; b++) for (float[] at : new float[][] { { 0, 0 }, { 75, 0 }, { -140, 40 }, { 200, -70 } }) { int k = b; asked.add(text("facing " + Display.BillboardConstraints.values()[b].getSerializedName() + ", turned " + (int) at[0] + " " + (int) at[1], several, e -> { set(e, Display.class, "DATA_BILLBOARD_RENDER_CONSTRAINTS_ID", (byte) k); e.setYRot(at[0]); e.setXRot(at[1]); })); }
        var q = new org.joml.Quaternionf().rotationXYZ(0.4f, 0.9f, -0.3f); var r = new org.joml.Quaternionf().rotationXYZ(-0.2f, 0.1f, 1.1f);
        asked.add(text("moved", hello, e -> set(e, Display.class, "DATA_TRANSLATION_ID", new org.joml.Vector3f(0.5f, 1.5f, -1f))));
        asked.add(text("scaled", hello, e -> set(e, Display.class, "DATA_SCALE_ID", new org.joml.Vector3f(2f, 3f, 0.5f))));
        asked.add(text("mirrored", hello, e -> set(e, Display.class, "DATA_SCALE_ID", new org.joml.Vector3f(-1f, 1f, 1f))));
        asked.add(text("turned one way", hello, e -> set(e, Display.class, "DATA_LEFT_ROTATION_ID", q)));
        asked.add(text("turned the other way", hello, e -> set(e, Display.class, "DATA_RIGHT_ROTATION_ID", r)));
        asked.add(text("moved, scaled and turned", several, e -> { set(e, Display.class, "DATA_TRANSLATION_ID", new org.joml.Vector3f(0.5f, 1.5f, -1f)); set(e, Display.class, "DATA_SCALE_ID", new org.joml.Vector3f(2f, 3f, 0.5f)); set(e, Display.class, "DATA_LEFT_ROTATION_ID", q); set(e, Display.class, "DATA_RIGHT_ROTATION_ID", r); set(e, Display.class, "DATA_BILLBOARD_RENDER_CONSTRAINTS_ID", (byte) 3); }));
        for (int[] l : new int[][] { { 15, 15 }, { 0, 0 }, { 7, 3 } }) asked.add(text("lit " + l[0] + " " + l[1], hello, e -> set(e, Display.class, "DATA_BRIGHTNESS_OVERRIDE_ID", new net.minecraft.util.Brightness(l[0], l[1]).pack())));
        asked.add(text("coloured", say("red ").withColor(0xff5555).append(say("green ").withStyle(net.minecraft.ChatFormatting.GREEN)).append(say("orange").withColor(0xff8800)), plain));
        for (var how : List.of(net.minecraft.ChatFormatting.BOLD, net.minecraft.ChatFormatting.ITALIC, net.minecraft.ChatFormatting.UNDERLINE, net.minecraft.ChatFormatting.STRIKETHROUGH)) asked.add(text("written " + how.getName(), say("Styled").withStyle(how), plain));
        asked.add(text("written bold in a shadow", say("Styled").withStyle(net.minecraft.ChatFormatting.BOLD, net.minecraft.ChatFormatting.AQUA), e -> set(e, WORDS, "DATA_STYLE_FLAGS_ID", (byte) 1)));
        asked.add(text("a translated name", net.minecraft.network.chat.Component.translatable("block.minecraft.stone"), plain));
        for (Figure f : asked) f.tick(1);
        Consumer<Entity> large = e -> set(e, Display.class, "DATA_SCALE_ID", new org.joml.Vector3f(3f, 3f, 3f)), faint = e -> set(e, WORDS, "DATA_TEXT_OPACITY_ID", (byte) 60), red = e -> set(e, WORDS, "DATA_BACKGROUND_COLOR_ID", 0xc0ff0000);
        for (int at : new int[] { 1, 4, 10, 14 }) {
            asked.add(changing("growing, " + at + " ticks in", hello, plain, large, 10, at));
            asked.add(changing("fading, " + at + " ticks in", hello, plain, faint, 10, at));
            asked.add(changing("reddening, " + at + " ticks in", hello, plain, red, 10, at));
        }
        asked.add(changing("grown at once", hello, plain, large, 0, 1));
        for (Figure f : asked) keep(f);
    }

    static void bolts() throws Exception {
        for (long seed : new long[] { 0, 1, 42, -7, 0x5deece66dL, 123456789012345L, Long.MIN_VALUE }) {
            Figure f = new Figure(EntityType.LIGHTNING_BOLT, "forked by " + seed);
            AskEntities.pair(f, AskEntities.server(EntityType.LIGHTNING_BOLT), List.of());
            f.seed = seed;
            keep(f);
        }
    }

    static void lines() throws Exception {
        double[][] places = { { 3, 1.2, 4 }, { -6, -2.5, 1.5 }, { 0.5, 0.2, -9 }, { -12, 7, -14 } };
        for (double[] at : places) for (int k = 0; k < 7; k++) {
            if (k > 0 && at != places[0]) continue;
            Player who = new RemotePlayer(AskEntities.stage, new GameProfile(AskEntities.WHO, "Someone"));
            who.setId(ANGLER); who.setUUID(AskEntities.WHO);
            float turned = k == 1 ? 140 : k == 2 ? -65 : 30;
            who.absMoveTo(Stage.X, Stage.Y, Stage.Z, turned, 15f); who.setYHeadRot(turned); who.setYBodyRot(turned);
            if (k == 3) { who.setShiftKeyDown(true); who.setPose(Pose.CROUCHING); }
            if (k == 4) who.setMainArm(HumanoidArm.LEFT);
            String kind = "thrown to " + at[0] + " " + at[1] + " " + at[2] + new String[] { "", ", its angler turned about", ", its angler turned aside", ", its angler crouching", ", by a left hand", ", from the other hand", ", its angler swinging" }[k];
            Figure f = new Figure(EntityType.FISHING_BOBBER, kind);
            f.send(AskEntities.playerInfo(who));
            new ServerEntity(null, who, 3, false, p -> {}).sendPairingData(null, p -> { if (!(p instanceof ClientboundUpdateAttributesPacket)) f.send(p); });
            f.send(new ClientboundSetEquipmentPacket(ANGLER, List.of(Pair.of(k == 5 ? EquipmentSlot.OFFHAND : EquipmentSlot.MAINHAND, new ItemStack(Items.FISHING_ROD)))));
            hook(f, who, at);
            if (k == 6) { f.send(new ClientboundAnimatePacket(who, 0)); f.tick(2); }
            keep(f);
        }
        for (float fov : new float[] { 30, 70, 110 }) for (float[] way : new float[][] { { 20, 10 }, { -130, 60 }, { 95, -45 } }) mine("fov " + (int) fov + " looking " + (int) way[0] + " " + (int) way[1], fov, way, 0, false);
        for (float swing : new float[] { 0.1f, 0.4f, 0.8f }) mine("swung " + swing, 70, new float[] { 20, 10 }, swing, false);
        mine("from the other hand", 70, new float[] { 20, 10 }, 0, true);
    }
    static void mine(String kind, float fov, float[] way, float swing, boolean off) throws Exception {
        Figure f = new Figure(EntityType.FISHING_BOBBER, "one's own, " + kind);
        f.me = true; f.fov = fov; f.yaw = way[0]; f.pitch = way[1]; f.swing = swing; f.off = off;
        hook(f, AskItems.me, new double[] { 3, 1.2, 4 });
        keep(f);
    }
    static void hook(Figure f, Player who, double[] at) {
        var h = AskEntities.server(EntityType.FISHING_BOBBER);
        h.setUUID(new UUID(0, ANGLER));
        h.setPos(Stage.X + at[0], Stage.Y + at[1], Stage.Z + at[2]);
        ((net.minecraft.world.entity.projectile.FishingHook) h).setOwner(who);
        new ServerEntity(null, h, 3, false, p -> {}).sendPairingData(null, f::send);
        who.fishing = null;
    }

    @SuppressWarnings("unchecked")
    public static void main(String[] args) throws Exception {
        AskItems.ready();
        AskEntities.stage = AskItems.stage;
        AskEntities.codec = (net.minecraft.network.codec.StreamCodec) GameProtocols.CLIENTBOUND_TEMPLATE.bind(RegistryFriendlyByteBuf.decorator(Stage.access)).codec();
        var mc = Vanilla.minecraft;
        var letters = new Screens.Textures();
        var fonts = Screens.fonts(letters, true);
        var font = new net.minecraft.client.gui.Font(fonts::get, false);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "font", font);
        Vanilla.set(Drawing.entities.getRenderer(AskEntities.server(EntityType.TEXT_DISPLAY)), Class.forName("net.minecraft.client.renderer.entity.DisplayRenderer$TextDisplayRenderer"), "font", font);
        var window = Vanilla.blank(com.mojang.blaze3d.platform.Window.class);
        for (String f : new String[] { "width", "framebufferWidth" }) Vanilla.set(window, com.mojang.blaze3d.platform.Window.class, f, 1280);
        for (String f : new String[] { "height", "framebufferHeight" }) Vanilla.set(window, com.mojang.blaze3d.platform.Window.class, f, 720);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "window", window);
        texts(); bolts(); lines();

        var asked = new ByteArrayOutputStream(); var q = new DataOutputStream(asked);
        var said = new ByteArrayOutputStream(); var o = new DataOutputStream(said);
        o.writeInt(kept.size());
        for (Figure f : kept) { o.writeByte(f.line.length / 3); for (float v : f.line) o.writeFloat(v); }
        var pictures = new TreeMap<String, Screens.Texture>();
        letters.all.forEach((l, t) -> { if (t instanceof Screens.Texture p && p.image != null && !p.white) pictures.put(l.getPath(), p); });
        o.writeShort(pictures.size());
        for (var p : pictures.entrySet()) {
            var i = p.getValue();
            o.writeUTF(p.getKey()); o.writeShort(i.wide); o.writeShort(i.high);
            for (int y = 0; y < i.high; y++) for (int x = 0; x < i.wide; x++) o.writeInt(Integer.reverseBytes(i.image.getPixelRGBA(i.left + x, i.top + y)));
        }
        q.writeByte(Stage.SKY); q.writeByte(Stage.BLOCK);
        q.writeInt(kept.size()); o.writeInt(kept.size());
        for (Figure f : kept) {
            q.writeInt(Float.floatToIntBits(f.yaw)); q.writeInt(Float.floatToIntBits(f.pitch)); q.writeInt(Float.floatToIntBits(f.fov)); q.writeInt(Float.floatToIntBits(f.swing));
            q.writeByte(f.me ? f.off ? 2 : 1 : 0); q.writeInt((int) (f.seed >>> 32)); q.writeInt((int) f.seed);
            q.writeShort(f.steps.size());
            for (Object s : f.steps) if (s instanceof byte[] raw) { q.writeByte(0); q.writeInt(raw.length); q.write(raw); } else { q.writeByte(1); q.writeInt((Integer) s); }
            o.writeUTF(f.type.toShortString()); o.writeUTF(f.kind); o.writeUTF(Drawing.entities.getRenderer(AskEntities.server(f.type)).getClass().getSimpleName());
            o.write(f.drawn);
        }
        o.writeShort(Drawing.words.size());
        for (String w : Drawing.words.keySet()) o.writeUTF(w);
        Path to = Path.of(args[0]);
        AskEntities.write(to.resolve("figures.asked.gz"), asked); AskEntities.write(to.resolve("figures.said.gz"), said);
        Steps.write(to.resolve("figures.how.gz"), kept);
        System.out.println("figures " + kept.size() + ", with a line " + kept.stream().filter(f -> f.line.length > 0).count() + ", raw " + said.size());
        System.exit(0);
    }
}

/** Every block a block entity renderer draws, in every state that looks different, with the data and events that change it. */
final class BlockEntities {
    record Case(BlockState state, String kind, List<Object> steps, byte[] drawn) implements Steps.Drawn { public byte[] draw() throws Exception { return BlockEntities.draw(state, steps); } }
    static final List<Case> kept = new ArrayList<>();
    static final Map<String, Set<String>> dropped = new TreeMap<>();

    /** Blocks put down around it, by how far from it they are. */
    record Built(Map<BlockPos, BlockState> by) {}

    /** A conduit in water, in frames of every size and make: whether it wakes, whether its eye opens, and how all of it turns. */
    static void conduits() {
        BlockState water = Blocks.WATER.defaultBlockState(), it = Blocks.CONDUIT.defaultBlockState().setValue(net.minecraft.world.level.block.state.properties.BlockStateProperties.WATERLOGGED, true);
        var pool = new HashMap<BlockPos, BlockState>();
        for (var p : BlockPos.betweenClosed(-1, -1, -1, 1, 1, 1)) if (!p.equals(BlockPos.ZERO)) pool.put(p.immutable(), water);
        var ring = new ArrayList<BlockPos>();
        for (var p : BlockPos.betweenClosed(-2, -2, -2, 2, 2, 2)) {
            int x = Math.abs(p.getX()), y = Math.abs(p.getY()), z = Math.abs(p.getZ());
            if ((x == 2 || y == 2 || z == 2) && (x == 0 || y == 0 || z == 0)) ring.add(p.immutable());
        }
        Random r = new Random(23);
        BlockState[] right = { Blocks.PRISMARINE.defaultBlockState(), Blocks.PRISMARINE_BRICKS.defaultBlockState(), Blocks.DARK_PRISMARINE.defaultBlockState(), Blocks.SEA_LANTERN.defaultBlockState() };
        var seen = new HashSet<String>();
        java.util.function.BiFunction<Integer, BlockState, Built> frame = (n, of) -> {
            var all = new ArrayList<>(ring); Collections.shuffle(all, r);
            var by = new HashMap<>(pool);
            for (int i = 0; i < n; i++) by.put(all.get(i), of != null ? of : right[r.nextInt(4)]);
            return new Built(by);
        };
        for (int n : new int[] { 1, 2, 5, 13, 30, 40, 65, 66, 100, 131, 132, 170, 198, 500 }) keep(it, "awake for " + n + " ticks", List.of(frame.apply(ring.size(), null), n), seen);
        for (int n : new int[] { 0, 8, 15, 16, 17, 30, 41, 42 }) keep(it, "with " + n + " blocks of its frame", List.of(frame.apply(n, null), 9), new HashSet<>());
        for (BlockState of : right) keep(it, "in a frame of " + BuiltInRegistries.BLOCK.getKey(of.getBlock()).getPath(), List.of(frame.apply(ring.size(), of), 9), new HashSet<>());
        for (var of : List.of(Blocks.PRISMARINE_SLAB, Blocks.PRISMARINE_STAIRS, Blocks.PRISMARINE_WALL, Blocks.DARK_PRISMARINE_STAIRS, Blocks.STONE, Blocks.GLOWSTONE)) keep(it, "in a frame of " + BuiltInRegistries.BLOCK.getKey(of).getPath(), List.of(frame.apply(ring.size(), of.defaultBlockState()), 9), new HashSet<>());
        // What may stand in its water.
        for (BlockState in : new BlockState[] { Blocks.AIR.defaultBlockState(), Blocks.STONE.defaultBlockState(), Blocks.LAVA.defaultBlockState(), Blocks.KELP.defaultBlockState(), Blocks.SEAGRASS.defaultBlockState(), Blocks.BUBBLE_COLUMN.defaultBlockState(), Blocks.WATER.defaultBlockState().setValue(net.minecraft.world.level.block.LiquidBlock.LEVEL, 3), Blocks.OAK_STAIRS.defaultBlockState(), Blocks.OAK_STAIRS.defaultBlockState().setValue(net.minecraft.world.level.block.state.properties.BlockStateProperties.WATERLOGGED, true), Blocks.ICE.defaultBlockState() })
            for (BlockPos at : new BlockPos[] { new BlockPos(0, 1, 0), new BlockPos(-1, -1, 1) }) {
                var by = new HashMap<>(frame.apply(ring.size(), null).by); by.put(at, in);
                keep(it, "beside " + in.toString().replaceAll("Block\\{minecraft:|\\}", "") + " at " + at.toShortString(), List.of(new Built(by), 9), new HashSet<>());
            }
        // It looks around every fortieth tick only.
        for (int n : new int[] { 29, 30, 31, 60 }) {
            keep(it, "its frame built " + n + " ticks ago", List.of(new Built(pool), 10, frame.apply(ring.size(), null), n), new HashSet<>());
            keep(it, "its water gone " + n + " ticks ago", List.of(frame.apply(ring.size(), null), 10, new Built(Map.of(new BlockPos(0, 1, 0), Blocks.AIR.defaultBlockState())), n), new HashSet<>());
        }
    }

    static BlockState at(String id) { return BuiltInRegistries.BLOCK.get(ResourceLocation.withDefaultNamespace(id)).defaultBlockState(); }

    /** A beacon on bases of every size and make, under everything that colours or stops its beam. */
    static void beacons() {
        BlockState it = Blocks.BEACON.defaultBlockState();
        java.util.function.BiFunction<Integer, BlockState, HashMap<BlockPos, BlockState>> base = (levels, of) -> {
            var by = new HashMap<BlockPos, BlockState>();
            for (int l = 1; l <= levels; l++) for (var p : BlockPos.betweenClosed(-l, -l, -l, l, -l, l)) by.put(p.immutable(), of);
            return by;
        };
        java.util.function.BiConsumer<String, Map<BlockPos, BlockState>> beam = (kind, by) -> keep(it, kind, List.of(new Built(by), 95), new HashSet<>(), true);
        BlockState iron = at("iron_block");
        for (int l = 0; l <= 4; l++) beam.accept("on " + l + " layers", base.apply(l, iron));
        for (String of : new String[] { "gold_block", "diamond_block", "emerald_block", "netherite_block", "copper_block", "stone" }) beam.accept("on " + of, base.apply(1, at(of)));
        for (BlockPos gone : new BlockPos[] { new BlockPos(0, -1, 0), new BlockPos(1, -1, 1), new BlockPos(-1, -1, 0) }) { var by = base.apply(1, iron); by.remove(gone); beam.accept("with a hole in its base at " + gone.toShortString(), by); }
        { var by = base.apply(1, iron); by.put(new BlockPos(1, -1, 0), at("gold_block")); by.put(new BlockPos(0, -1, 0), at("diamond_block")); beam.accept("on a base of several metals", by); }
        for (int n : new int[] { 85, 100, 110, 119, 120, 133 }) keep(it, "after " + n + " ticks", List.of(new Built(base.apply(1, iron)), n), new HashSet<>(), true);
        for (DyeColor c : DyeColor.values()) for (String of : new String[] { "_stained_glass", "_stained_glass_pane" }) {
            var by = base.apply(1, iron); by.put(new BlockPos(0, 2, 0), at(c.getName() + of)); beam.accept("through " + c.getName() + of, by);
        }
        String[][] towers = {
            { "red_stained_glass", "blue_stained_glass" }, { "red_stained_glass", "red_stained_glass" }, { "red_stained_glass", null, "red_stained_glass" }, { "red_stained_glass", "blue_stained_glass", "blue_stained_glass", "blue_stained_glass" },
            { "lime_stained_glass", null, "pink_stained_glass", null, null, "white_stained_glass", "black_stained_glass_pane" }, { "white_stained_glass", "orange_stained_glass" },
            { "glass" }, { "tinted_glass" }, { "stone" }, { "bedrock" }, { "oak_leaves" }, { "water" }, { "ice" }, { "oak_slab" }, { "oak_stairs" }, { "torch" }, { "slime_block" }, { "end_rod" }, { "obsidian" }, { "end_portal_frame" }, { "beacon" }, { "glowstone" }, { "tnt" },
            { "red_stained_glass", "stone" }, { null, null, null, "stone" }, { "red_stained_glass", "bedrock", "blue_stained_glass" } };
        for (String[] t : towers) {
            var by = base.apply(1, iron);
            for (int i = 0; i < t.length; i++) if (t[i] != null) by.put(new BlockPos(0, i + 1, 0), at(t[i]));
            beam.accept("under " + String.join(" ", Arrays.stream(t).map(x -> x == null ? "nothing" : x).toList()), by);
        }
    }

    /** What a brush has bared, from each side; and the mob that turns in a trial spawner. */
    static void bared() throws Exception {
        for (var block : List.of(Blocks.SUSPICIOUS_SAND, Blocks.SUSPICIOUS_GRAVEL)) for (int dusted = 0; dusted < 4; dusted++) for (var side : Direction.values()) for (String item : new String[] { "diamond", "stone" }) {
            if (dusted == 0 && side != Direction.UP) continue;
            BlockState s = block.defaultBlockState().setValue(net.minecraft.world.level.block.state.properties.BlockStateProperties.DUSTED, dusted);
            keep(s, "dusted " + dusted + " from " + side.getName() + ", hiding " + item, told(s, "{item:{id:'minecraft:" + item + "',count:1},hit_direction:" + side.get3DDataValue() + "}"), new HashSet<>());
        }
        for (var mood : net.minecraft.world.level.block.entity.trialspawner.TrialSpawnerState.values()) for (boolean ominous : new boolean[] { false, true }) for (String mob : new String[] { "zombie", "spider", "slime", "breeze" }) for (int n : new int[] { 0, 7, 40 }) {
            if (ominous && n != 7) continue;
            BlockState s = Blocks.TRIAL_SPAWNER.defaultBlockState().setValue(net.minecraft.world.level.block.state.properties.BlockStateProperties.TRIAL_SPAWNER_STATE, mood).setValue(net.minecraft.world.level.block.state.properties.BlockStateProperties.OMINOUS, ominous);
            var steps = new ArrayList<Object>(told(s, "{spawn_data:{entity:{id:'minecraft:" + mob + "'}}}")); if (n > 0) steps.add(n);
            keep(s, mood.getSerializedName() + (ominous ? " and ominous" : "") + ", " + mob + " after " + n + " ticks", steps, new HashSet<>(), true);
        }
    }

    static byte[] encode(Packet<?> p) {
        ByteBuf b = Unpooled.buffer();
        AskEntities.codec.encode(b, (Packet<? super ClientGamePacketListener>) p);
        byte[] raw = new byte[b.readableBytes()]; b.getBytes(0, raw); return raw;
    }

    static byte[] draw(BlockState state, List<Object> steps) throws Exception {
        Stage stage = AskEntities.stage;
        stage.block = state;
        var be = ((net.minecraft.world.level.block.EntityBlock) state.getBlock()).newBlockEntity(Stage.AT, state);
        stage.held = be;
        be.setLevel(stage);
        // Something built around it is looked at every fortieth tick, from the first on.
        boolean built = steps.stream().anyMatch(s -> s instanceof Built), early = built && !state.is(Blocks.BEACON);
        stage.around = built ? new HashMap<>(Map.of(Stage.AT, state)) : null;
        stage.getLevelData().setGameTime(early ? -1 : 0);
        stage.top = built ? Stage.AT.getY() + 1 + steps.stream().filter(s -> s instanceof Built).flatMap(s -> ((Built) s).by.keySet().stream()).mapToInt(BlockPos::getY).max().orElse(0) : null;
        for (Object s : steps) {
            if (s instanceof Built b) { b.by.forEach((p, what) -> stage.around.put(Stage.AT.offset(p), what)); continue; }
            if (s instanceof byte[] raw) { ((Packet<ClientGamePacketListener>) codecPacket(raw)).handle(Stage.connection); continue; }
            net.minecraft.world.level.block.entity.BlockEntityTicker ticker = ((net.minecraft.world.level.block.EntityBlock) state.getBlock()).getTicker(stage, state, be.getType());
            for (int i = 0; i < (Integer) s; i++) { stage.getLevelData().setGameTime(stage.getGameTime() + 1); if (ticker != null) ticker.tick(stage, Stage.AT, state, be); }
        }
        Drawing d = new Drawing();
        PoseStack pose = Steps.stack();
        pose.translate(-0.5f, 0, -0.5f);
        renderer(be).render(be, early ? 0f : 1f, pose, d, LevelRenderer.getLightColor(stage, Stage.AT), net.minecraft.client.renderer.texture.OverlayTexture.NO_OVERLAY);
        stage.around = null; stage.top = null;
        return Steps.quads(d);
    }
    /** Water around a block is asked with the blocks. */
    static boolean wet(BlockState s) { return s.getOptionalValue(net.minecraft.world.level.block.state.properties.BlockStateProperties.WATERLOGGED).orElse(false); }
    static Packet<?> codecPacket(byte[] raw) { return AskEntities.codec.decode(Unpooled.wrappedBuffer(raw)); }
    static net.minecraft.client.renderer.blockentity.BlockEntityRenderer renderer(net.minecraft.world.level.block.entity.BlockEntity be) {
        return (net.minecraft.client.renderer.blockentity.BlockEntityRenderer) ((Map<?, ?>) Vanilla.get(Drawing.blockEntities, BlockEntityRenderDispatcher.class, "renderers")).get(be.getType());
    }

    static void keep(BlockState state, String kind, List<Object> steps, Set<String> seen) { keep(state, kind, steps, seen, false); }
    static void keep(BlockState state, String kind, List<Object> steps, Set<String> seen, boolean evenNothing) {
        try {
            byte[] once = draw(state, steps);
            if (once.length <= 4 && !evenNothing || !seen.add(Base64.getEncoder().encodeToString(java.security.MessageDigest.getInstance("SHA-1").digest(once)))) return;
            for (int i = 0; i < 2; i++) if (!Arrays.equals(once, draw(state, steps))) { dropped.computeIfAbsent("differs each time it is asked", k -> new TreeSet<>()).add(state.getBlock() + " " + kind); return; }
            kept.add(new Case(state, kind, steps, once));
        } catch (Throwable t) {
            Throwable r = t; while (r.getCause() != null) r = r.getCause();
            StackTraceElement[] s = r.getStackTrace();
            dropped.computeIfAbsent(r + " at " + (s.length > 0 ? s[0] : "?"), k -> new TreeSet<>()).add(state.getBlock() + " " + kind);
        }
    }

    /** What a server holds in it: written as a command would write it. */
    static List<Object> told(BlockState state, String data) throws Exception {
        var be = ((net.minecraft.world.level.block.EntityBlock) state.getBlock()).newBlockEntity(Stage.AT, state);
        AskEntities.stage.block = state; AskEntities.stage.held = be;
        be.setLevel(AskEntities.stage);
        be.loadWithComponents(net.minecraft.nbt.TagParser.parseTag(data), Stage.access);
        Packet<?> p = be.getUpdatePacket();
        if (p == null) throw new IllegalStateException("tells the client nothing");
        return List.of(encode(p));
    }

    static void ask(Path to) throws Exception {
        AskEntities.stage.clear();
        var data = new LinkedHashMap<net.minecraft.world.level.block.entity.BlockEntityType<?>, List<String>>();
        List<String> banners = new ArrayList<>();
        Stage.access.registryOrThrow(Registries.BANNER_PATTERN).holders().forEach(h -> banners.add("{patterns:[{pattern:'" + h.key().location() + "',color:'red'}]}"));
        banners.add("{patterns:[{pattern:'minecraft:stripe_top',color:'blue'},{pattern:'minecraft:creeper',color:'lime'}]}");
        data.put(net.minecraft.world.level.block.entity.BlockEntityType.BANNER, banners);
        List<String> pots = new ArrayList<>();
        for (Item i : BuiltInRegistries.ITEM) if (AskEntities.name(i).endsWith("_pottery_sherd")) pots.add("{sherds:['" + "minecraft:" + AskEntities.name(i) + "','minecraft:brick','minecraft:brick','minecraft:brick']}");
        pots.add("{sherds:['minecraft:angler_pottery_sherd','minecraft:prize_pottery_sherd','minecraft:skull_pottery_sherd','minecraft:heart_pottery_sherd']}");
        data.put(net.minecraft.world.level.block.entity.BlockEntityType.DECORATED_POT, pots);
        data.put(net.minecraft.world.level.block.entity.BlockEntityType.CAMPFIRE, List.of("{Items:[{Slot:0b,id:'minecraft:beef',count:1},{Slot:1b,id:'minecraft:cod',count:1},{Slot:2b,id:'minecraft:potato',count:1},{Slot:3b,id:'minecraft:chicken',count:1}]}"));
        data.put(net.minecraft.world.level.block.entity.BlockEntityType.MOB_SPAWNER, List.of("{SpawnData:{entity:{id:'minecraft:pig'}}}", "{SpawnData:{entity:{id:'minecraft:zombie'}}}", "{SpawnData:{entity:{id:'minecraft:spider'}}}"));
        data.put(net.minecraft.world.level.block.entity.BlockEntityType.BRUSHABLE_BLOCK, List.of("{item:{id:'minecraft:diamond',count:1},hit_direction:1}", "{item:{id:'minecraft:emerald',count:1},hit_direction:3}"));
        data.put(net.minecraft.world.level.block.entity.BlockEntityType.VAULT, List.of("{shared_data:{display_item:{id:'minecraft:diamond',count:1}}}"));
        data.put(net.minecraft.world.level.block.entity.BlockEntityType.PISTON, List.of("{blockState:{Name:'minecraft:stone'},facing:2,progress:0.5f,extending:1b,source:0b}", "{blockState:{Name:'minecraft:oak_stairs'},facing:1,progress:0.5f,extending:0b,source:0b}"));

        for (var block : BuiltInRegistries.BLOCK) {
            if (!(block instanceof net.minecraft.world.level.block.EntityBlock e)) continue;
            var be = e.newBlockEntity(Stage.AT, block.defaultBlockState());
            if (be == null || renderer(be) == null || block == Blocks.STRUCTURE_BLOCK) continue; // its box is drawn for operators only
            Set<String> seen = new HashSet<>();
            for (BlockState s : block.getStateDefinition().getPossibleStates()) if (!wet(s)) keep(s, "standing", List.of(), seen);
            BlockState plain = block.defaultBlockState();
            if (wet(plain)) plain = plain.setValue(net.minecraft.world.level.block.state.properties.BlockStateProperties.WATERLOGGED, false);
            boolean colour = block instanceof net.minecraft.world.level.block.AbstractBannerBlock b && b.getColor() != DyeColor.WHITE;
            for (String d : colour ? List.<String>of() : data.getOrDefault(be.getType(), List.of())) {
                try { keep(plain, "holding " + d.replaceAll("[{}'\\[\\]]|minecraft:", ""), told(plain, d), seen); }
                catch (Throwable t) { dropped.computeIfAbsent("data refused: " + t, k -> new TreeSet<>()).add(block + " " + d); }
            }
            for (int n : new int[] { 6, 25 }) keep(plain, "after " + n + " ticks", List.of(n), seen);
            for (int n : new int[] { 4, 12 }) try { seen.add(Base64.getEncoder().encodeToString(java.security.MessageDigest.getInstance("SHA-1").digest(draw(plain, List.of(n))))); } catch (Throwable t) { /* told of above */ }
            // One player looks in, a bell is struck from each side, a pot shakes or refuses.
            for (int type = 0; type < 3; type++) for (int value = 0; value < 6; value++)
                for (int n : new int[] { 4, 12 }) keep(plain, "block event " + type + " " + value, List.of(encode(new ClientboundBlockEventPacket(Stage.AT, block, type, value)), n), seen);
        }
        conduits();
        beacons();
        bared();

        var asked = new ByteArrayOutputStream(); var q = new DataOutputStream(asked);
        var said = new ByteArrayOutputStream(); var o = new DataOutputStream(said);
        q.writeByte(Stage.SKY); q.writeByte(Stage.BLOCK); q.writeInt(Float.floatToIntBits(Drawing.VIEW_YAW)); q.writeInt(Float.floatToIntBits(Drawing.VIEW_PITCH));
        q.writeInt(kept.size()); o.writeInt(kept.size());
        for (Case c : kept) {
            q.writeShort(net.minecraft.world.level.block.Block.getId(c.state)); q.writeShort(c.steps.size());
            for (Object s : c.steps)
                if (s instanceof byte[] raw) { q.writeByte(0); q.writeInt(raw.length); q.write(raw); }
                else if (s instanceof Built b) { q.writeByte(2); q.writeShort(b.by.size()); for (var e : new TreeMap<>(b.by).entrySet()) { q.writeByte(e.getKey().getX() + 64); q.writeByte(e.getKey().getY() + 64); q.writeByte(e.getKey().getZ() + 64); q.writeShort(net.minecraft.world.level.block.Block.getId(e.getValue())); } }
                else { q.writeByte(1); q.writeInt((Integer) s); }
            var be = ((net.minecraft.world.level.block.EntityBlock) c.state.getBlock()).newBlockEntity(Stage.AT, c.state);
            String state = c.state.toString().replaceAll(".*\\}", "");
            o.writeUTF(BuiltInRegistries.BLOCK.getKey(c.state.getBlock()).getPath()); o.writeUTF(c.kind + (c.kind.equals("standing") ? " " + state : ""));
            o.writeUTF(renderer(be).getClass().getSimpleName() + (c.state.getRenderShape() == net.minecraft.world.level.block.RenderShape.MODEL ? ", beside its model" : ""));
            o.write(c.drawn);
        }
        o.writeShort(Drawing.words.size());
        for (String w : Drawing.words.keySet()) o.writeUTF(w);
        AskEntities.write(to.resolve("block-entities.asked.gz"), asked); AskEntities.write(to.resolve("block-entities.said.gz"), said);
        Steps.write(to.resolve("block-entities.how.gz"), kept);
        for (var d : dropped.entrySet()) System.out.println("  not asked, " + d.getValue().size() + ": " + d.getKey() + ": " + String.join(", ", d.getValue()));
        System.out.println("block entity cases " + kept.size() + " of " + kept.stream().map(c -> c.state.getBlock()).distinct().count() + " blocks, raw " + said.size());
    }
}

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
            boolean title = p.biome.isEmpty();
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
                q.writeInt(p.ticks); q.writeByte(p.biome.isEmpty() ? 255 : World.biomeId(p.biome)); q.writeByte(p.place()); q.writeByte(p.sky << 4 | p.torch);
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

/** Pistons firing among every block there is: what `PistonBaseBlock.triggerEvent` moves, breaks and leaves alone, where `PistonMovingBlockEntity.tick` has each moving block, and what `PistonHeadRenderer` draws of it. */
final class Pushed {
    static final int LOW = -2, WIDE = 20; // the box looked at, across and along
    static Stage stage;
    static net.minecraft.client.renderer.blockentity.PistonHeadRenderer renderer;
    static final List<Object[]> drawn = new ArrayList<>();
    static DataOutputStream asked, said;
    static int yards, moments;
    /** Every state spoken of, by its number, so that what is wrong can be told by name. */
    static final TreeMap<Integer, String> names = new TreeMap<>();
    static int id(BlockState s) { int n = net.minecraft.world.level.block.Block.getId(s); names.computeIfAbsent(n, k -> s.toString().replace("Block{minecraft:", "").replace("}", "")); return n; }

    /** Keeps which block is drawn, how far it has been carried and by which cell it is lit. */
    static final class Keeps extends net.minecraft.client.renderer.block.ModelBlockRenderer {
        Keeps() { super(null); }
        @Override public void tesselateBlock(net.minecraft.world.level.BlockAndTintGetter l, net.minecraft.client.resources.model.BakedModel m, BlockState s, BlockPos at, PoseStack where, VertexConsumer out, boolean sides, net.minecraft.util.RandomSource r, long seed, int overlay) {
            drawn.add(new Object[] { s, where.last().pose().getTranslation(new org.joml.Vector3f()), at });
        }
    }
    static final class Draws extends BlockRenderDispatcher {
        final Keeps keeps = new Keeps();
        Draws() { super(Vanilla.shaper, null, Vanilla.blockColors); }
        @Override public net.minecraft.client.renderer.block.ModelBlockRenderer getModelRenderer() { return keeps; }
    }

    static BlockState piston(boolean sticky, Direction way) { return (sticky ? Blocks.STICKY_PISTON : Blocks.PISTON).defaultBlockState().setValue(net.minecraft.world.level.block.DirectionalBlock.FACING, way); }
    static final int PUSH = 0, PULL = 1, DROP = 2, TICK = 3;

    /** One yard: what stands in it, then a piston at 8, y, 8 told to do this and that. `x, y, z` of what stands are from the piston. */
    static void yard(String thing, String story, int height, boolean sticky, Direction way, LinkedHashMap<BlockPos, BlockState> stands, int... acts) throws Exception {
        BlockPos at = new BlockPos(8, height, 8);
        int floor = Math.max(height - 14, stage.getMinBuildHeight()), roof = Math.min(height + 14, stage.getMaxBuildHeight());
        // A new piece of world: nine chunks of air.
        var store = Vanilla.get(stage.getChunkSource(), ClientChunkCache.class, "storage");
        var held = (java.util.concurrent.atomic.AtomicReferenceArray<net.minecraft.world.level.chunk.LevelChunk>) Vanilla.get(store, store.getClass(), "chunks");
        ((List<?>) Vanilla.get(stage, Level.class, "blockEntityTickers")).clear(); ((List<?>) Vanilla.get(stage, Level.class, "pendingBlockEntityTickers")).clear();
        for (int cz = -1; cz < 2; cz++) for (int cx = -1; cx < 2; cx++) held.set((Integer) Vanilla.call(store.getClass(), store, "getIndex", cx, cz), new net.minecraft.world.level.chunk.LevelChunk(stage, new net.minecraft.world.level.ChunkPos(cx, cz)));
        var all = new LinkedHashMap<BlockPos, BlockState>();
        stands.forEach((p, s) -> { var q = at.offset(p); if (!q.equals(at) && q.getY() >= stage.getMinBuildHeight() && q.getY() < stage.getMaxBuildHeight()) all.put(q, s); });
        all.put(at, piston(sticky, way));
        asked.writeShort(height); asked.writeShort(floor); asked.writeShort(roof); asked.writeShort(all.size());
        for (var e : all.entrySet()) {
            // As the server's own chunk says it: nothing beside it has a say.
            stage.setBlock(e.getKey(), e.getValue(), 2 | 16);
            asked.writeByte(e.getKey().getX() - LOW); asked.writeShort(e.getKey().getY()); asked.writeByte(e.getKey().getZ() - LOW); asked.writeShort(id(e.getValue()));
        }
        var before = new BlockState[WIDE * WIDE * (roof - floor)];
        for (int i = 0; i < before.length; i++) before[i] = stage.getBlockState(cell(i, floor));
        said.writeUTF(thing); said.writeUTF(story); said.writeByte(acts.length); asked.writeByte(acts.length);
        for (int act : acts) {
            stage.broken = new ArrayList<>();
            asked.writeByte(act);
            int param = way.get3DDataValue();
            // `ClientPacketListener.handleBlockEvent`.
            if (act != TICK) stage.blockEvent(at, piston(sticky, way).getBlock(), act, param); else Vanilla.call(Level.class, stage, "tickBlockEntities");
            said.writeByte(act);
            asked.writeByte(param);
            var changed = new ArrayList<Integer>();
            for (int i = 0; i < before.length; i++) if (stage.getBlockState(cell(i, floor)) != before[i]) changed.add(i);
            said.writeShort(changed.size());
            for (int i : changed) { var p = cell(i, floor); said.writeByte(p.getX() - LOW); said.writeShort(p.getY()); said.writeByte(p.getZ() - LOW); said.writeShort(id(stage.getBlockState(p))); }
            said.writeShort(stage.broken.size());
            for (var b : stage.broken) { var p = (BlockPos) b[0]; said.writeByte(p.getX() - LOW); said.writeShort(p.getY()); said.writeByte(p.getZ() - LOW); said.writeShort(id((BlockState) b[1])); }
            var movers = new ArrayList<net.minecraft.world.level.block.piston.PistonMovingBlockEntity>();
            for (int i : changed) if (stage.getBlockEntity(cell(i, floor)) instanceof net.minecraft.world.level.block.piston.PistonMovingBlockEntity m) movers.add(m);
            said.writeShort(movers.size());
            for (var m : movers) {
                var p = m.getBlockPos();
                said.writeByte(p.getX() - LOW); said.writeShort(p.getY()); said.writeByte(p.getZ() - LOW);
                for (float part : new float[] { 0, 0.5f, 1 }) {
                    drawn.clear();
                    renderer.render(m, part, new PoseStack(), kind -> null, 0, 0);
                    said.writeByte(drawn.size());
                    for (var d : drawn) {
                        var by = (org.joml.Vector3f) d[1]; var lit = (BlockPos) d[2];
                        said.writeShort(id((BlockState) d[0]));
                        said.writeByte(Math.round(by.x * 64)); said.writeByte(Math.round(by.y * 64)); said.writeByte(Math.round(by.z * 64));
                        said.writeByte(lit.getX() - p.getX()); said.writeByte(lit.getY() - p.getY()); said.writeByte(lit.getZ() - p.getZ());
                    }
                }
            }
            moments++;
        }
        yards++;
    }
    static BlockPos cell(int i, int floor) { return new BlockPos(LOW + i % WIDE, floor + i / WIDE / WIDE, LOW + i / WIDE % WIDE); }

    /** So many ticks. */
    static int[] acts(Object... what) {
        var all = new ArrayList<Integer>();
        for (int i = 0; i < what.length; i += 2) { all.add((Integer) what[i]); for (int t = 0; t < (Integer) what[i + 1]; t++) all.add(TICK); }
        return all.stream().mapToInt(i -> i).toArray();
    }

    static LinkedHashMap<BlockPos, BlockState> stands(Object... what) {
        var all = new LinkedHashMap<BlockPos, BlockState>();
        for (int i = 0; i < what.length; i += 2) all.put((BlockPos) what[i], (BlockState) what[i + 1]);
        return all;
    }

    public static void main(String[] args) throws Exception {
        Vanilla.start();
        stage = Stage.start();
        stage.real = true;
        // A vine or kelp that becomes the tip of its plant gets an age by luck: the same luck every time here, and any age is right.
        Vanilla.set(stage, Level.class, "random", net.minecraft.util.RandomSource.create(1));
        for (var tip : List.of(Blocks.WEEPING_VINES, Blocks.TWISTING_VINES, Blocks.CAVE_VINES, Blocks.KELP)) for (BlockState s : tip.getStateDefinition().getPossibleStates()) id(s);
        renderer = Vanilla.blank(net.minecraft.client.renderer.blockentity.PistonHeadRenderer.class);
        Vanilla.set(renderer, renderer.getClass(), "blockRenderer", new Draws());
        var asks = new ByteArrayOutputStream(); asked = new DataOutputStream(asks);
        var says = new ByteArrayOutputStream(); said = new DataOutputStream(says);
        Random r = new Random(17);
        BlockState stone = Blocks.STONE.defaultBlockState(), slime = Blocks.SLIME_BLOCK.defaultBlockState(), honey = Blocks.HONEY_BLOCK.defaultBlockState();
        var ways = Direction.values();
        for (var b : BuiltInRegistries.BLOCK) {
            if (b.defaultBlockState().isAir()) continue;
            String name = BuiltInRegistries.BLOCK.getKey(b).getPath();
            var states = b.getStateDefinition().getPossibleStates();
            for (int k = 0; k < 3; k++) {
                BlockState s = k == 0 ? b.defaultBlockState() : states.get(r.nextInt(states.size()));
                Direction w = ways[r.nextInt(6)]; BlockPos next = BlockPos.ZERO.relative(w), far = next.relative(w), side = next.relative(ways[(w.ordinal() + 2) % 6]);
                yard(name, "pushed and pulled back", 64, true, w, stands(next, s), acts(PUSH, 8, PULL, 8));
                yard(name, "behind a stone that is pushed", 64, false, w, stands(next, stone, far, s), acts(PUSH, 3));
                yard(name, "beside slime that is pushed", 64, false, w, stands(next, slime, side, s), acts(PUSH, 3));
            }
        }
        // How many it can move, in every direction, up to the ends of the world.
        for (Direction w : ways) for (boolean sticky : new boolean[] { false, true }) {
            for (int n = 0; n < 14; n++) { var row = stands(); for (int i = 1; i <= n && i < 10; i++) row.put(BlockPos.ZERO.relative(w, i), i == 1 ? slime : stone); for (int i = 10; i <= n; i++) row.put(BlockPos.ZERO.relative(w, 1).relative(ways[(w.ordinal() + 2) % 6], i - 9), slime); yard("a row of blocks", n + " blocks " + w + (sticky ? ", sticky" : ""), 64, sticky, w, row, acts(PUSH, 8, sticky ? PULL : DROP, 8)); }
            for (int height : new int[] { stage.getMinBuildHeight(), stage.getMinBuildHeight() + 1, stage.getMinBuildHeight() + 2, stage.getMaxBuildHeight() - 3, stage.getMaxBuildHeight() - 2, stage.getMaxBuildHeight() - 1 })
                yard("the ends of the world", "at " + height + " " + w + (sticky ? ", sticky" : ""), height, sticky, w, stands(BlockPos.ZERO.relative(w), stone), acts(PUSH, 8, sticky ? PULL : DROP, 8));
            // Told again before it is done.
            for (int n = 0; n < 8; n++) for (int act : new int[] { PULL, DROP }) yard("a short pulse", (act == PULL ? "pulled" : "let go") + " after " + n + " ticks " + w + (sticky ? ", sticky" : ""), 64, sticky, w, stands(BlockPos.ZERO.relative(w), stone, BlockPos.ZERO.relative(w, 2), slime), acts(PUSH, n, act, 1, PUSH, 2, act, 8));
        }
        // Heaps of all kinds, with much that sticks.
        BlockState[] kinds = { slime, slime, slime, honey, honey, stone, stone, Blocks.OBSIDIAN.defaultBlockState(), Blocks.TORCH.defaultBlockState(), Blocks.WHITE_GLAZED_TERRACOTTA.defaultBlockState(), Blocks.CHEST.defaultBlockState(), Blocks.OAK_LEAVES.defaultBlockState(), Blocks.OAK_FENCE.defaultBlockState(), Blocks.WATER.defaultBlockState(), piston(false, Direction.UP), Blocks.REDSTONE_WIRE.defaultBlockState(), Blocks.OAK_STAIRS.defaultBlockState() };
        for (int n = 0; n < 600; n++) {
            Direction w = ways[r.nextInt(6)]; boolean sticky = n % 2 == 0;
            var heap = stands();
            int full = 25 + r.nextInt(50);
            for (int i = 0; i < 125; i++) if (r.nextInt(100) < full) heap.put(BlockPos.ZERO.relative(w, 2).offset(i % 5 - 2, i / 5 % 5 - 2, i / 25 - 2), kinds[r.nextInt(n % 3 == 0 ? 7 : kinds.length)]);
            heap.put(BlockPos.ZERO.relative(w), r.nextBoolean() ? slime : honey);
            yard("a heap of sticky blocks", "heap " + n, 64, sticky, w, heap, acts(PUSH, 7, sticky ? PULL : DROP, 7));
        }
        var q = new ByteArrayOutputStream(); new DataOutputStream(q).writeInt(yards); asks.writeTo(q);
        var o = new ByteArrayOutputStream(); var top = new DataOutputStream(o);
        top.writeShort(names.size()); for (var e : names.entrySet()) { top.writeShort(e.getKey()); top.writeUTF(e.getValue()); }
        top.writeInt(yards); says.writeTo(o);
        AskEntities.write(Path.of(args[0]).resolve("pistons.asked.gz"), q); AskEntities.write(Path.of(args[0]).resolve("pistons.said.gz"), o);
        System.out.println("yards " + yards + ", moments " + moments + ", raw " + o.size());
    }
}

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

/** Every sound event there is, played through vanilla's own engine: which of its files luck picks, and what the sound card is told of it. */
final class Played {
    /** The game's files that are not in its jar, by name: only which sounds there are is read, so the others stand empty. */
    record Held(Path game, Set<String> names) implements net.minecraft.server.packs.PackResources {
        public net.minecraft.server.packs.resources.IoSupplier<InputStream> getRootResource(String... p) { return null; }
        public net.minecraft.server.packs.resources.IoSupplier<InputStream> getResource(PackType t, ResourceLocation at) {
            String name = at.getNamespace() + "/" + at.getPath();
            return name.equals("minecraft/sounds.json") ? () -> open() : names.contains(name) ? InputStream::nullInputStream : null;
        }
        InputStream open() throws IOException { return java.nio.file.Files.newInputStream(game.resolve("sounds.json")); }
        public void listResources(PackType t, String space, String folder, ResourceOutput out) {
            for (String n : names) if (n.startsWith(space + "/" + folder + "/")) out.accept(ResourceLocation.fromNamespaceAndPath(space, n.substring(space.length() + 1)), InputStream::nullInputStream);
        }
        public Set<String> getNamespaces(PackType t) { return Set.of("minecraft"); }
        public <T> T getMetadataSection(net.minecraft.server.packs.metadata.MetadataSectionSerializer<T> s) { return null; }
        public net.minecraft.server.packs.PackLocationInfo location() { return new net.minecraft.server.packs.PackLocationInfo("files", net.minecraft.network.chat.Component.literal("files"), net.minecraft.server.packs.repository.PackSource.BUILT_IN, Optional.empty()); }
        public void close() {}
    }
    static com.mojang.blaze3d.audio.Library.Pool pool;
    static final class Card extends com.mojang.blaze3d.audio.Library {
        @Override public com.mojang.blaze3d.audio.Channel acquireChannel(Pool of) { pool = of; return (com.mojang.blaze3d.audio.Channel) Vanilla.call(com.mojang.blaze3d.audio.Channel.class, null, "create"); }
        @Override public com.mojang.blaze3d.audio.Listener getListener() { return new com.mojang.blaze3d.audio.Listener(); }
    }
    /** No file is ever ready, and nothing waits for one. */
    static final class Unread extends net.minecraft.client.sounds.SoundBufferLibrary {
        Unread() { super(null); }
        @Override public java.util.concurrent.CompletableFuture<com.mojang.blaze3d.audio.SoundBuffer> getCompleteBuffer(ResourceLocation at) { return new java.util.concurrent.CompletableFuture<>(); }
        @Override public java.util.concurrent.CompletableFuture<AudioStream> getStream(ResourceLocation at, boolean again) { return new java.util.concurrent.CompletableFuture<>(); }
    }

    public static void main(String[] args) throws Exception {
        Vanilla.start();
        Path game = Path.of(args[1]);
        var names = new TreeSet<String>();
        try (var in = java.nio.file.Files.newBufferedReader(game.resolve("assets.json"))) { names.addAll(com.google.gson.JsonParser.parseReader(in).getAsJsonObject().getAsJsonObject("objects").keySet()); }
        var files = new MultiPackResourceManager(PackType.CLIENT_RESOURCES, List.of(new Held(game, names)));
        Class<?> M = net.minecraft.client.sounds.SoundManager.class, E = SoundEngine.class;
        var manager = Vanilla.blank(net.minecraft.client.sounds.SoundManager.class);
        var ready = Vanilla.call(M, manager, "prepare", files, InactiveProfiler.INSTANCE);
        Vanilla.set(manager, M, "registry", Vanilla.get(ready, ready.getClass(), "registry"));
        var engine = new SoundEngine(manager, Vanilla.minecraft.options, files);
        var card = new Card();
        Vanilla.set(engine, E, "library", card); Vanilla.set(engine, E, "listener", card.getListener());
        Vanilla.set(engine, E, "channelAccess", new ChannelAccess(card, Runnable::run)); Vanilla.set(engine, E, "soundBuffers", new Unread());
        Vanilla.UNSAFE.putBoolean(engine, Vanilla.UNSAFE.objectFieldOffset(Vanilla.field(E, "loaded")), true);

        float[][] cues = { { 1, 1 }, { 0.3f, 0.8f }, { 4, 1.7f }, { 1.5f, 0.3f }, { 0.5f, 2.6f }, { 0.01f, 0.5f }, { 1, 2 }, { 16, 1 } };
        var asked = new ByteArrayOutputStream(); var q = new DataOutputStream(asked);
        var said = new ByteArrayOutputStream(); var o = new DataOutputStream(said);
        int tries = 32, silent = 0;
        var events = new ArrayList<SoundEvent>(); BuiltInRegistries.SOUND_EVENT.forEach(events::add);
        q.writeShort(events.size()); q.writeShort(tries); o.writeShort(events.size()); o.writeShort(tries);
        for (SoundEvent e : events) {
            String name = e.getLocation().getPath();
            q.writeUTF(name); o.writeUTF(name);
            for (int i = 0; i < tries; i++) {
                // Seeds as a server sends them, small and large.
                long seed = i < 8 ? i : new Random(name.hashCode() * 31L + i).nextLong();
                float[] c = cues[i % cues.length];
                q.writeInt((int) (seed >>> 32)); q.writeInt((int) seed); q.writeFloat(c[0]); q.writeFloat(c[1]);
                org.lwjgl.openal.AL10.TOLD.clear(); pool = null;
                var s = new net.minecraft.client.resources.sounds.SimpleSoundInstance(e, SoundSource.BLOCKS, c[0], c[1], net.minecraft.util.RandomSource.create(seed), 8.5, 65.5, 8.5);
                engine.play(s);
                o.writeFloat(c[0]); o.writeFloat(c[1]);
                o.writeBoolean(pool != null);
                if (pool == null) { silent++; continue; }
                var told = org.lwjgl.openal.AL10.TOLD;
                o.writeUTF(s.getSound().getLocation().getPath()); o.writeBoolean(pool == com.mojang.blaze3d.audio.Library.Pool.STREAMING);
                // AL_GAIN, AL_PITCH, AL_MAX_DISTANCE; it falls away in a straight line from the ear itself.
                o.writeFloat(told.get(0x100A)[0]); o.writeFloat(told.get(0x1003)[0]); o.writeFloat(told.get(0x1023)[0]);
                if (told.get(0x1021)[0] != 1 || told.get(0x1020)[0] != 0 || told.get(0xD000)[0] != 0xD003) throw new IllegalStateException(name + " falls away some other way");
            }
        }
        AskEntities.write(Path.of(args[0]).resolve("soundevents.asked.gz"), asked); AskEntities.write(Path.of(args[0]).resolve("soundevents.said.gz"), said);
        System.out.println("events " + events.size() + ", tries " + tries + " each, silent " + silent + ", raw " + said.size());
        System.exit(0);
    }
}

/** What `tools/dump-movement` told of vanilla's own player among blocks, parted in what was asked and what came of it. */
final class Moved {
    record Place(byte[] asked, long came, BitSet by) {}
    /** Of all the places asked, so many are kept for each rule: common ones are come by everywhere, and hay is seldom landed on. */
    static final int EACH = 400;

    public static void main(String[] args) throws Exception {
        var from = new DataInputStream(new BufferedInputStream(new FileInputStream(args[2] + "/moved.bin")));
        int places = from.readInt();
        if (from.readByte() != 0) throw new IllegalStateException("every tick is told, where one number for each place was asked for");
        int rules = from.readUnsignedShort();
        var names = new String[rules]; for (int i = 0; i < rules; i++) names[i] = from.readUTF();
        var all = new ArrayList<Place>();
        int[] seen = new int[rules];
        for (int n = 0; n < places; n++) {
            var bytes = new ByteArrayOutputStream(); var asked = new DataOutputStream(bytes);
            pass(from, asked, 9); int high = pass(from, asked, 1)[0]; pass(from, asked, 1 + high);
            pass(from, asked, 2 * pass(from, asked, 1)[0]); pass(from, asked, 12);
            int f = java.nio.ByteBuffer.wrap(pass(from, asked, 4)).getInt();
            pass(from, asked, 4 + 12 * 8 + 4 + 6 * 8 + 4 + ((f & 32768) != 0 ? 32 : 0) + ((f & 65536) != 0 ? 8 : 0)); // the border, and the chunk that has not come
            int ticks = java.nio.ByteBuffer.wrap(pass(from, asked, 2)).getShort();
            for (int t = 0; t < ticks; t++) if ((pass(from, asked, 1)[0] & 128) != 0) pass(from, asked, 8);
            long came = from.readLong();
            var by = new BitSet();
            for (int k = from.readUnsignedShort(); k > 0; k--) by.set(from.readUnsignedShort());
            by.stream().forEach(r -> seen[r]++);
            all.add(new Place(bytes.toByteArray(), came, by));
        }
        if (from.read() >= 0) throw new IllegalStateException("more was told than places were asked");
        // The rarest rules choose first.
        var kept = new BitSet(); int[] has = new int[rules];
        for (int r : java.util.stream.IntStream.range(0, rules).boxed().sorted(Comparator.comparingInt(r -> seen[r])).mapToInt(r -> r).toArray())
            for (int n = 0; n < places && has[r] < EACH; n++) if (!kept.get(n) && all.get(n).by.get(r)) { kept.set(n); all.get(n).by.stream().forEach(k -> has[k]++); }

        var asks = new ByteArrayOutputStream(); var asked = new DataOutputStream(asks);
        var says = new ByteArrayOutputStream(); var said = new DataOutputStream(says);
        asked.writeInt(kept.cardinality());
        said.writeShort(rules); for (String name : names) said.writeUTF(name);
        said.writeInt(kept.cardinality());
        for (int n = kept.nextSetBit(0); n >= 0; n = kept.nextSetBit(n + 1)) {
            var place = all.get(n);
            asked.write(place.asked); said.writeLong(place.came); said.write(Arrays.copyOf(place.by.toByteArray(), (rules + 7) / 8));
        }
        AskEntities.write(Path.of(args[0], "movement.asked.gz"), asks); AskEntities.write(Path.of(args[0], "movement.said.gz"), says);
        System.out.println("movement: " + kept.cardinality() + " of " + places + " places kept; come by least: " + java.util.stream.IntStream.range(0, rules).filter(r -> has[r] > 0 && has[r] < EACH).mapToObj(r -> names[r] + " " + has[r]).toList());
        System.exit(0);
    }
    static byte[] pass(DataInputStream from, DataOutputStream to, int n) throws IOException { byte[] b = from.readNBytes(n); if (b.length != n) throw new EOFException(); to.write(b); return b; }
}

/** The sounds that follow something: a cart on its rails, the one ridden in, a bee, a guardian's beam, a digging sniffer and the wind over an elytra, as loud and as high as vanilla has them tick by tick. */
final class Followed {
    /** The client's own player in one tick: what it rides, whether its head is under, whether it glides, and how fast it goes. */
    record Me(int vehicle, boolean under, boolean gliding, float speed) {}
    static final class Case {
        final String thing; final EntityType<?> type; final int ticks;
        final TreeMap<Integer, List<byte[]>> told = new TreeMap<>(); final TreeMap<Integer, Me> me = new TreeMap<>();
        final Entity there; // as the server has it
        boolean ages; // a guardian counts how long it has aimed as it ticks
        Case(String thing, EntityType<?> type, int ticks) { this.thing = thing; this.type = type; this.ticks = ticks; there = type == null ? null : AskEntities.server(type); }
        Case send(int tick, Packet<?> p) { told.computeIfAbsent(tick, k -> new ArrayList<>()).add(BlockEntities.encode(p)); return this; }
        /** It comes into sight, after whatever is done to it first. */
        Case comes(int tick, Consumer<Entity> with) { with.accept(there); new ServerEntity(null, there, 3, false, p -> {}).sendPairingData(null, p -> { if (!(p instanceof ClientboundUpdateAttributesPacket)) send(tick, p); }); there.getEntityData().packDirty(); return this; }
        Case turns(int tick, Consumer<Entity> into) { into.accept(there); var d = there.getEntityData().packDirty(); if (d == null) throw new IllegalStateException(thing + " does not change at " + tick); return send(tick, new ClientboundSetEntityDataPacket(AskEntities.ID, d)); }
        Case goes(int tick, double x, double y, double z) { return send(tick, new ClientboundSetEntityMotionPacket(AskEntities.ID, new net.minecraft.world.phys.Vec3(x, y, z))); }
        Case event(int tick, int what) { return send(tick, new ClientboundEntityEventPacket(there, (byte) what)); }
        Case gone(int tick) { return send(tick, new ClientboundRemoveEntitiesPacket(AskEntities.ID)); }
        Case me(int tick, Me m) { me.put(tick, m); return this; }
        Me at(int tick) { var e = me.floorEntry(tick); return e == null ? new Me(0, false, false, 0) : e.getValue(); }
        /** Standing, creeping, and faster and faster, then still again: from `from` on, five ticks each. */
        Case paces(int from) { double[] v = { 0, 0.006, 0.02, 0.2, 0.45, 0.9, 0, 0.3 }; for (int i = 0; i < v.length; i++) goes(from + 5 * i, v[i] * 0.6, i % 2 * 0.4, v[i] * -0.8); return this; }
    }
    static final List<Case> cases = new ArrayList<>();
    static Case ask(String thing, EntityType<?> type, int ticks) { var c = new Case(thing, type, ticks); cases.add(c); return c; }

    static void questions() {
        Consumer<Entity> plain = e -> {}, silent = e -> e.setSilent(true), aloud = e -> e.setSilent(false);
        for (var t : List.of(EntityType.MINECART, EntityType.CHEST_MINECART, EntityType.FURNACE_MINECART, EntityType.TNT_MINECART, EntityType.HOPPER_MINECART, EntityType.SPAWNER_MINECART, EntityType.COMMAND_BLOCK_MINECART))
            ask(t.toShortString() + " at every pace", t, 45).comes(0, plain).paces(2);
        ask("a minecart that keeps going", EntityType.MINECART, 450).comes(0, plain).goes(1, 0.3, 0, 0.2);
        ask("a minecart that goes away", EntityType.MINECART, 14).comes(0, plain).goes(1, 0.4, 0, 0).gone(8);
        ask("a silent minecart", EntityType.MINECART, 14).comes(0, silent).goes(1, 0.4, 0, 0).turns(6, aloud);
        ask("a minecart falling silent", EntityType.MINECART, 20).comes(0, plain).goes(1, 0.4, 0, 0).turns(6, silent).turns(12, aloud);
        Consumer<Entity> small = e -> ((AgeableMob) e).setBaby(true), grown = e -> ((AgeableMob) e).setBaby(false), angry = e -> ((net.minecraft.world.entity.animal.Bee) e).setRemainingPersistentAngerTime(400), calm = e -> ((net.minecraft.world.entity.animal.Bee) e).setRemainingPersistentAngerTime(0);
        ask("a bee at every pace", EntityType.BEE, 45).comes(0, plain).paces(2);
        ask("a small bee at every pace", EntityType.BEE, 45).comes(0, small).paces(2);
        ask("an angry bee at every pace", EntityType.BEE, 45).comes(0, angry).paces(2);
        ask("a small angry bee at every pace", EntityType.BEE, 45).comes(0, small.andThen(angry)).paces(2);
        ask("a bee losing its temper and finding it", EntityType.BEE, 30).comes(0, plain).goes(1, 0.2, 0.1, 0.2).turns(6, angry).turns(16, calm);
        ask("a bee growing up", EntityType.BEE, 16).comes(0, small).goes(1, 0.2, 0.1, 0.2).turns(8, grown);
        ask("a bee that goes away", EntityType.BEE, 14).comes(0, plain).goes(1, 0.2, 0.1, 0.2).gone(8);
        ask("a silent bee", EntityType.BEE, 14).comes(0, silent).goes(1, 0.2, 0.1, 0.2).turns(6, aloud);
        ask("a bee falling silent", EntityType.BEE, 14).comes(0, plain).goes(1, 0.2, 0.1, 0.2).turns(6, silent);
        Me in = new Me(AskEntities.ID, false, false, 0), under = new Me(AskEntities.ID, true, false, 0), out = new Me(0, false, false, 0);
        ask("riding a minecart at every pace", EntityType.MINECART, 48).comes(0, plain).me(3, in).paces(4);
        ask("riding a minecart under water at every pace", EntityType.MINECART, 48).comes(0, plain).me(3, under).paces(4);
        ask("riding a minecart into water and out", EntityType.MINECART, 30).comes(0, plain).goes(1, 0.4, 0, 0).me(3, in).me(10, under).me(20, in);
        ask("getting out of a minecart and in again", EntityType.MINECART, 30).comes(0, plain).goes(1, 0.4, 0, 0).me(3, in).me(10, out).me(20, in);
        ask("riding a silent minecart", EntityType.MINECART, 14).comes(0, silent).goes(1, 0.4, 0, 0).me(3, in);
        ask("riding a minecart that goes away", EntityType.MINECART, 14).comes(0, plain).goes(1, 0.4, 0, 0).me(3, in).me(9, out).gone(9);
        ask("riding a pig", EntityType.PIG, 14).comes(0, plain).goes(1, 0.4, 0, 0).me(3, in);
        for (EntityType<?> t : List.of(EntityType.GUARDIAN, EntityType.ELDER_GUARDIAN)) {
            Consumer<Entity> aims = e -> Vanilla.call(net.minecraft.world.entity.monster.Guardian.class, e, "setActiveAttackTarget", 1), rests = e -> Vanilla.call(net.minecraft.world.entity.monster.Guardian.class, e, "setActiveAttackTarget", 0);
            String it = t.toShortString();
            for (var c : List.of(
                ask(it + " aiming for long", t, 110).comes(0, plain).turns(2, aims).event(2, 21),
                ask(it + " aiming and giving up", t, 60).comes(0, plain).turns(2, aims).event(2, 21).turns(30, rests),
                ask(it + " aiming, giving up and aiming again", t, 60).comes(0, plain).turns(2, aims).event(2, 21).turns(20, rests).turns(25, aims).event(25, 21),
                ask(it + " aiming and gone", t, 40).comes(0, plain).turns(2, aims).event(2, 21).gone(20),
                ask(it + " aiming in silence", t, 20).comes(0, silent).turns(2, aims).event(2, 21),
                ask(it + " told to aim at nothing", t, 20).comes(0, plain).event(2, 21))) c.ages = true;
        }
        Class<?> S = net.minecraft.world.entity.animal.sniffer.Sniffer.class;
        for (var state : net.minecraft.world.entity.animal.sniffer.Sniffer.State.values()) {
            Consumer<Entity> does = e -> e.getEntityData().set((EntityDataAccessor<net.minecraft.world.entity.animal.sniffer.Sniffer.State>) Vanilla.get(null, S, "DATA_STATE"), state, true);
            ask("a sniffer told to dig while " + state.name().toLowerCase(), EntityType.SNIFFER, 12).comes(0, does).event(2, 63);
        }
        Consumer<Entity> digs = e -> e.getEntityData().set((EntityDataAccessor<net.minecraft.world.entity.animal.sniffer.Sniffer.State>) Vanilla.get(null, S, "DATA_STATE"), net.minecraft.world.entity.animal.sniffer.Sniffer.State.DIGGING), rises = e -> e.getEntityData().set((EntityDataAccessor<net.minecraft.world.entity.animal.sniffer.Sniffer.State>) Vanilla.get(null, S, "DATA_STATE"), net.minecraft.world.entity.animal.sniffer.Sniffer.State.RISING);
        ask("a sniffer digging and rising", EntityType.SNIFFER, 30).comes(0, plain).turns(2, digs).event(2, 63).turns(15, rises);
        ask("a sniffer digging and gone", EntityType.SNIFFER, 30).comes(0, plain).turns(2, digs).event(2, 63).gone(15);
        ask("a sniffer digging in silence", EntityType.SNIFFER, 12).comes(0, silent).turns(2, digs).event(2, 63);
        for (float v : new float[] { 0, 0.0002f, 0.3f, 1f, 1.7f, 1.85f, 2.5f }) ask("gliding at " + v, null, 60).me(2, new Me(0, false, true, v));
        ask("gliding for a moment", null, 60).me(2, new Me(0, false, true, 1.2f)).me(8, new Me(0, false, false, 1.2f));
        ask("gliding, landing and gliding again", null, 120).me(2, new Me(0, false, true, 1.2f)).me(35, new Me(0, false, false, 0.2f)).me(50, new Me(0, false, true, 1.6f));
        ask("gliding faster and slower", null, 90).me(2, new Me(0, false, true, 0.5f)).me(30, new Me(0, false, true, 1.5f)).me(50, new Me(0, false, true, 2.2f)).me(70, new Me(0, false, true, 0.1f));
    }

    /** As `SoundEngine` takes what follows something: what is queued begins at the next tick, and what may not be heard is stopped before it ticks. */
    static final class Ears extends net.minecraft.client.sounds.SoundManager {
        List<net.minecraft.client.resources.sounds.TickableSoundInstance> live, queued;
        Ears() { super(null); }
        void start() { live = new ArrayList<>(); queued = new ArrayList<>(); }
        @Override public void play(net.minecraft.client.resources.sounds.SoundInstance s) {
            if (!s.canPlaySound() || Heard.number(s, "volume") <= 0 && !s.canStartSilent()) return;
            if (s instanceof net.minecraft.client.resources.sounds.TickableSoundInstance t) live.add(t); else throw new IllegalStateException("a sound that follows nothing: " + s.getLocation());
        }
        @Override public void queueTickingSound(net.minecraft.client.resources.sounds.TickableSoundInstance t) { queued.add(t); }
        void turn() {
            var now = List.copyOf(queued); queued.clear(); now.forEach(this::play);
            for (var t : List.copyOf(live)) { boolean may = t.canPlaySound(); t.tick(); if (!may || t.isStopped()) live.remove(t); }
        }
    }

    static void run(Case c, DataOutputStream q, DataOutputStream o) throws Exception {
        Stage stage = AskEntities.stage;
        stage.clear();
        var me = AskItems.me;
        Vanilla.set(me, Entity.class, "removalReason", null);
        me.stopRiding(); Vanilla.call(Entity.class, me, "setSharedFlag", 7, false); flag(me, "wasFallFlying", false); me.setPos(Stage.X, Stage.Y, Stage.Z);
        stage.addEntity(me);
        var ears = (Ears) Vanilla.minecraft.getSoundManager(); ears.start();
        q.writeShort(c.ticks); o.writeUTF(c.thing); o.writeShort(c.ticks);
        for (int tick = 0; tick < c.ticks; tick++) {
            var told = c.told.getOrDefault(tick, List.of());
            q.writeByte(told.size());
            for (byte[] raw : told) { q.writeInt(raw.length); q.write(raw); ((Packet<ClientGamePacketListener>) BlockEntities.codecPacket(raw)).handle(Stage.connection); }
            Me now = c.at(tick);
            Entity it = stage.getEntity(AskEntities.ID);
            q.writeInt(now.vehicle); q.writeByte((now.under ? 1 : 0) | (now.gliding ? 2 : 0)); q.writeInt(Float.floatToIntBits(now.speed * now.speed));
            if (now.vehicle != 0 && me.getVehicle() == null) me.startRiding(it, true);
            if (now.vehicle == 0 && me.getVehicle() != null) me.stopRiding();
            flag(me, "wasUnderwater", now.under);
            me.setDeltaMovement(now.speed, 0, 0);
            if (now.gliding != me.isFallFlying()) Vanilla.call(Entity.class, me, "setSharedFlag", 7, now.gliding);
            flag(me, "wasFallFlying", now.gliding);
            if (c.ages && it != null) stage.tickNonPassenger(it);
            ears.turn();
            o.writeByte(ears.live.size());
            for (var t : ears.live) { o.writeUTF(t.getLocation().getPath()); o.writeByte(t.getSource().ordinal()); o.writeByte((t.isRelative() ? 1 : 0) | (t.isLooping() ? 2 : 0)); o.writeFloat(Heard.number(t, "volume")); o.writeFloat(Heard.number(t, "pitch")); }
        }
    }
    static void flag(Entity e, String name, boolean on) {
        for (Class<?> c = e.getClass(); c != null; c = c.getSuperclass()) for (var f : c.getDeclaredFields()) if (f.getName().equals(name)) { Vanilla.UNSAFE.putBoolean(e, Vanilla.UNSAFE.objectFieldOffset(f), on); return; }
        throw new IllegalStateException("no " + name);
    }

    @SuppressWarnings("unchecked")
    public static void main(String[] args) throws Exception {
        AskItems.ready();
        AskEntities.stage = AskItems.stage;
        AskEntities.codec = (net.minecraft.network.codec.StreamCodec) GameProtocols.CLIENTBOUND_TEMPLATE.bind(RegistryFriendlyByteBuf.decorator(Stage.access)).codec();
        Vanilla.set(Vanilla.minecraft, net.minecraft.client.Minecraft.class, "soundManager", Vanilla.blank(Ears.class));
        questions();
        var asked = new ByteArrayOutputStream(); var q = new DataOutputStream(asked);
        var said = new ByteArrayOutputStream(); var o = new DataOutputStream(said);
        q.writeInt(cases.size()); o.writeInt(cases.size());
        for (Case c : cases) run(c, q, o);
        AskEntities.write(Path.of(args[0]).resolve("moving-sounds.asked.gz"), asked); AskEntities.write(Path.of(args[0]).resolve("moving-sounds.said.gz"), said);
        System.out.println("sounds that follow " + cases.size() + ", ticks " + cases.stream().mapToInt(c -> c.ticks).sum() + ", raw " + said.size());
        System.exit(0);
    }
}

/** What is done to the view before anything is drawn in it: the stride, a blow, how wide it is, how bright night vision is and how dark a boss makes the world. */
final class Shaken {
    static final Class<?> G = GameRenderer.class;
    static DataOutputStream q, o;
    static int cases;
    static void ask(int what, String thing, String kind, float[] asked, float... said) throws IOException {
        cases++;
        q.writeByte(what); q.writeShort(asked.length); for (float f : asked) q.writeInt(Float.floatToIntBits(f));
        o.writeUTF(thing); o.writeUTF(kind); o.writeShort(said.length); for (float f : said) o.writeFloat(f);
    }
    static void number(Object of, Class<?> in, String field, float to) { Vanilla.UNSAFE.putFloat(of, Vanilla.UNSAFE.objectFieldOffset(Vanilla.field(in, field)), to); }
    static float[] moved(String by, float part) throws Exception { var pose = new PoseStack(); Vanilla.call(G, Vanilla.minecraft.gameRenderer, by, pose, part); return pose.last().pose().get(new float[16]); }

    public static void main(String[] args) throws Exception {
        AskItems.ready();
        var mc = Vanilla.minecraft; Class<?> MC = net.minecraft.client.Minecraft.class;
        var me = AskItems.me; Stage stage = AskItems.stage;
        Vanilla.set(mc, MC, "cameraEntity", me);
        window();
        Vanilla.set(mc, MC, "gui", Vanilla.blank(net.minecraft.client.gui.Gui.class));
        var game = mc.gameRenderer;
        Vanilla.set(game, G, "minecraft", mc);
        var drops = Vanilla.blank(LevelRenderer.class); Vanilla.set(drops, LevelRenderer.class, "minecraft", mc); // asked for the splashes of rain, which there is none of
        Vanilla.set(mc, MC, "levelRenderer", drops);
        Vanilla.set(game, G, "itemInHandRenderer", AskItems.hands);
        Vanilla.set(game, G, "lightTexture", Vanilla.blank(Still.class));
        var camera = new net.minecraft.client.Camera();
        camera.setup(stage, me, false, false, 1f);
        Vanilla.set(game, G, "mainCamera", camera);
        var asked = new ByteArrayOutputStream(); q = new DataOutputStream(asked);
        var said = new ByteArrayOutputStream(); o = new DataOutputStream(said);
        Random r = new Random(5);

        // How far it has walked before and after the tick, how strongly it swings before and after, and how far between the two it is seen.
        for (int i = 0; i < 60; i++) {
            float far = i < 4 ? 0 : r.nextFloat() * (i % 3 == 0 ? 2000 : 6), on = far + (i % 5 == 0 ? 0 : r.nextFloat() * 0.2f), was = i % 7 == 0 ? 0 : r.nextFloat() * 0.1f, is = i % 11 == 0 ? 0 : r.nextFloat() * 0.1f, part = i % 4 / 4f;
            me.walkDistO = far; me.walkDist = on; me.oBob = was; me.bob = is;
            ask(0, "stride", "walked " + on + ", swinging " + is + ", " + part + " on", new float[] { far, on, was, is, part }, moved("bobView", part));
        }
        // A blow: ticks left of so many, from which side, with the tilt the options ask for, dead for so long.
        for (float strength : new float[] { 1, 0.5f, 0 }) for (float from : new float[] { 0, 90, -45, 170 }) for (int left : new int[] { 10, 9, 7, 4, 1, 0 }) for (float part : new float[] { 0, 0.5f }) {
            if (strength != 1 && (from != 90 || part != 0)) continue;
            me.hurtTime = left; me.hurtDuration = 10; number(me, Player.class, "hurtDir", from); me.setHealth(20); me.deathTime = 0;
            Vanilla.set(mc.options.damageTiltStrength(), net.minecraft.client.OptionInstance.class, "value", (double) strength);
            ask(1, "blow", left + " ticks left from " + (int) from + ", " + part + " on, tilt " + strength, new float[] { left - part, 10, from, strength, -1 }, moved("bobHurt", part));
        }
        Vanilla.set(mc.options.damageTiltStrength(), net.minecraft.client.OptionInstance.class, "value", 1.0);
        for (int dead : new int[] { 0, 1, 5, 12, 19, 20, 40 }) for (int left : new int[] { 0, 6 }) {
            me.hurtTime = left; me.hurtDuration = 10; number(me, Player.class, "hurtDir", 30); me.setHealth(0); me.deathTime = dead;
            ask(1, "blow", "dead for " + dead + " ticks, " + left + " ticks left", new float[] { left - 0.25f, 10, 30, 1, dead + 0.25f }, moved("bobHurt", 0.25f));
        }
        me.setHealth(20); me.deathTime = 0; me.hurtTime = 0;

        // How wide the view is: tick after tick of walking speed, flying, a bow drawn and a spyglass, then what the eye is in and how long it has been dead.
        record Eye(float speed, float walking, boolean flying, int drawn, boolean scoping) {}
        Eye walks = new Eye(0.1f, 0.1f, false, -1, false), runs = new Eye(0.13f, 0.1f, false, -1, false), flies = new Eye(0.1f, 0.1f, true, -1, false), scopes = new Eye(0.1f, 0.1f, false, -1, true);
        var views = new LinkedHashMap<String, Eye[]>();
        java.util.function.BiFunction<Eye, Integer, Eye[]> keep = (e, n) -> { var all = new Eye[n]; Arrays.fill(all, e); return all; };
        java.util.function.BinaryOperator<Eye[]> then = (a, b) -> java.util.stream.Stream.concat(Arrays.stream(a), Arrays.stream(b)).toArray(Eye[]::new);
        views.put("walking", keep.apply(walks, 6)); views.put("running", keep.apply(runs, 12)); views.put("running and stopping", then.apply(keep.apply(runs, 8), keep.apply(walks, 8)));
        views.put("flying", keep.apply(flies, 10)); views.put("flying fast", keep.apply(new Eye(0.13f, 0.1f, true, -1, false), 10));
        for (int level = 1; level <= 5; level++) { views.put("speed " + level, keep.apply(new Eye(0.1f * (1 + 0.2f * level), 0.1f, false, -1, false), 10)); views.put("slowness " + level, keep.apply(new Eye(0.1f * Math.max(0, 1 - 0.15f * level), 0.1f, false, -1, false), 10)); }
        views.put("faster than the view can widen", keep.apply(new Eye(1.5f, 0.1f, false, -1, false), 12)); views.put("with no walking speed", keep.apply(new Eye(0.1f, 0, false, -1, false), 4));
        var bow = new Eye[30]; for (int i = 0; i < bow.length; i++) bow[i] = new Eye(0.1f, 0.1f, false, i, false);
        views.put("drawing a bow", bow); views.put("drawing a bow and letting go", then.apply(Arrays.copyOf(bow, 15), keep.apply(walks, 8)));
        views.put("through a spyglass", keep.apply(scopes, 10)); views.put("through a spyglass and back", then.apply(keep.apply(scopes, 8), keep.apply(walks, 8)));
        float[][] ways = { { 70, 1, 0, -1, 1 }, { 70, 1, 0, -1, 0.5f }, { 30, 1, 0, -1, 1 }, { 110, 0.5f, 0, -1, 1 }, { 70, 0, 0, -1, 1 }, { 70, 1, 1, -1, 1 }, { 70, 1, 2, -1, 1 }, { 70, 0.4f, 1, -1, 1 }, { 70, 1, 0, 3, 1 }, { 70, 1, 0, 30, 1 } }; // the option, how much of it effects may change, what the eye is in, dead for, part
        for (var v : views.entrySet()) for (float[] w : ways) {
            if (w != ways[0] && w != ways[1] && !v.getKey().equals("running and stopping") && !v.getKey().equals("drawing a bow and letting go")) continue;
            number(game, G, "fov", 1); number(game, G, "oldFov", 1);
            Vanilla.set(mc.options.fov(), net.minecraft.client.OptionInstance.class, "value", (int) w[0]);
            Vanilla.set(mc.options.fovEffectScale(), net.minecraft.client.OptionInstance.class, "value", (double) w[1]);
            stage.everywhere = w[2] == 1 ? Blocks.WATER.defaultBlockState() : w[2] == 2 ? Blocks.LAVA.defaultBlockState() : Blocks.AIR.defaultBlockState();
            me.setHealth(w[3] < 0 ? 20 : 0); me.deathTime = Math.max(0, (int) w[3]);
            Eye[] eyes = v.getValue();
            float[] in = new float[5 + eyes.length * 5], out = new float[eyes.length];
            System.arraycopy(w, 0, in, 0, 5); if (w[3] >= 0) in[3] = w[3] + w[4];
            for (int i = 0; i < eyes.length; i++) {
                Eye e = eyes[i];
                me.getAttribute(net.minecraft.world.entity.ai.attributes.Attributes.MOVEMENT_SPEED).setBaseValue(e.speed);
                me.getAbilities().setWalkingSpeed(e.walking); me.getAbilities().flying = e.flying;
                me.stopUsingItem();
                if (e.drawn >= 0 || e.scoping) {
                    var s = new ItemStack(e.scoping ? Items.SPYGLASS : Items.BOW);
                    me.getInventory().selected = 0; me.getInventory().items.set(0, s); me.startUsingItem(net.minecraft.world.InteractionHand.MAIN_HAND);
                    Vanilla.set(me, LivingEntity.class, "useItemRemaining", s.getUseDuration(me) - Math.max(0, e.drawn));
                }
                Vanilla.call(G, game, "tickFov");
                out[i] = ((Double) Vanilla.call(G, game, "getFov", camera, w[4], true)).floatValue();
                float[] one = { e.speed, e.walking, e.flying ? 1 : 0, e.drawn, e.scoping ? 1 : 0 };
                System.arraycopy(one, 0, in, 5 + i * 5, 5);
            }
            ask(2, "width of the view", v.getKey() + ", option " + (int) w[0] + ", effects " + w[1] + (w[2] == 1 ? ", in water" : w[2] == 2 ? ", in lava" : "") + (w[3] >= 0 ? ", dead for " + (int) w[3] : "") + ", " + w[4] + " on", in, out);
        }
        me.setHealth(20); me.deathTime = 0; me.stopUsingItem(); stage.everywhere = Blocks.AIR.defaultBlockState();

        var night = net.minecraft.world.effect.MobEffects.NIGHT_VISION;
        for (int left : new int[] { -1, 1, 2, 3, 5, 8, 10, 13, 50, 99, 150, 199, 200, 201, 202, 3600 }) {
            me.removeAllEffects(); me.forceAddEffect(new net.minecraft.world.effect.MobEffectInstance(night, left), null);
            ask(3, "night vision", left + " ticks left", new float[] { left }, GameRenderer.getNightVisionScale(me, 0));
        }
        me.removeAllEffects();

        for (int[] span : new int[][] { { 5, 5 }, { 25, 30 }, { 25, 100 }, { 1, 90 } }) {
            var overlay = new net.minecraft.client.gui.components.BossHealthOverlay(mc);
            Vanilla.set(mc.gui, net.minecraft.client.gui.Gui.class, "bossOverlay", overlay);
            number(game, G, "darkenWorldAmount", 0); number(game, G, "darkenWorldAmountO", 0);
            var boss = new net.minecraft.server.level.ServerBossEvent(net.minecraft.network.chat.Component.literal("a wither"), net.minecraft.world.BossEvent.BossBarColor.PURPLE, net.minecraft.world.BossEvent.BossBarOverlay.PROGRESS); boss.setDarkenScreen(true);
            overlay.update(ClientboundBossEventPacket.createAddPacket(boss));
            float[] out = new float[span[0] + span[1]];
            for (int i = 0; i < out.length; i++) {
                if (i == span[0]) overlay.update(ClientboundBossEventPacket.createRemovePacket(boss.getId()));
                game.tick();
                out[i] = game.getDarkenWorldAmount(1);
            }
            ask(4, "a boss's darkness", span[0] + " ticks near it and " + span[1] + " after", new float[] { span[0], span[1] }, out);
        }

        var first = new ByteArrayOutputStream(); new DataOutputStream(first).writeInt(cases); asked.writeTo(first);
        var second = new ByteArrayOutputStream(); new DataOutputStream(second).writeInt(cases); said.writeTo(second);
        AskEntities.write(Path.of(args[0]).resolve("camera.asked.gz"), first); AskEntities.write(Path.of(args[0]).resolve("camera.said.gz"), second);
        System.out.println("views " + cases + ", raw " + second.size());
        System.exit(0);
    }
    /** As large as `Camera.from_angles` is told: how near the eye the picture lies depends on its shape. */
    static void window() {
        var window = Vanilla.blank(com.mojang.blaze3d.platform.Window.class);
        for (String f : new String[] { "width", "framebufferWidth" }) Vanilla.set(window, com.mojang.blaze3d.platform.Window.class, f, 1280);
        for (String f : new String[] { "height", "framebufferHeight" }) Vanilla.set(window, com.mojang.blaze3d.platform.Window.class, f, 720);
        Vanilla.set(Vanilla.minecraft, net.minecraft.client.Minecraft.class, "window", window);
    }
    static final class Still extends LightTexture { Still() { super(null, null); } @Override public void tick() {} }
}

/** What the game has of each kind of file once resource packs lie over its own: which pack's file counts, which are added, and which are taken away. */
final class Packed {
    /** The kinds of file the client's list names, each a folder or a file of `assets/minecraft`. */
    static final String[] KINDS = { "atlases", "blockstates", "font", "font/include", "gpu_warnlist.json", "lang", "models/block", "models/item", "particles", "regional_compliancies.json", "shaders/core", "shaders/include", "shaders/post", "shaders/program", "sounds", "sounds.json", "texts", "textures/block", "textures/colormap", "textures/effect", "textures/entity", "textures/environment", "textures/font", "textures/gui", "textures/item", "textures/map", "textures/misc", "textures/mob_effect", "textures/models", "textures/painting", "textures/particle", "textures/trims" };
    static final Path AT = Path.of("packs");

    public static void main(String[] args) throws Exception {
        net.minecraft.SharedConstants.tryDetectVersion(); net.minecraft.server.Bootstrap.bootStrap();
        Files.createDirectories(AT);
        var jar = new net.minecraft.server.packs.FilePackResources.FileResourcesSupplier(Path.of(args[1], "client.jar")).openPrimary(place("vanilla"));
        var alone = new MultiPackResourceManager(PackType.CLIENT_RESOURCES, List.of(jar));

        // Packs that each do one thing to every kind: to its first file, its second, and so on.
        var replaces = new TreeMap<String, String>(); var takes = new ArrayList<String>(); var over = new TreeMap<String, String>(); var broken = new TreeMap<String, String>();
        var twice = new TreeMap<String, String>(); var last = new TreeMap<String, String>();
        var why = new TreeMap<String, String>();
        for (String kind : KINDS) {
            if (kind.equals("lang")) continue;
            boolean one = kind.contains(".");
            var has = listed(alone, kind).keySet();
            List<String> own = one ? List.of(kind) : has.stream().filter(p -> !p.endsWith(".mcmeta")).toList();
            String end = one ? "" : own.isEmpty() ? ".ogg" : own.get(0).substring(own.get(0).lastIndexOf('.'));
            String[] does = { "a pack replaces", "a pack takes away", "a pack's part for this version replaces", "a pack without its card is left out", "the higher of two packs counts" };
            for (int i = 0; i < does.length && i < own.size(); i++) {
                String path = own.get(i);
                if (why.putIfAbsent(path, does[i]) != null) continue;
                String text = "{\"" + does[i] + "\":\"" + path + "\"}";
                switch (i) {
                    case 0 -> replaces.put("assets/minecraft/" + path, text);
                    case 1 -> takes.add(path);
                    case 2 -> { over.put("newer/assets/minecraft/" + path, text); over.put("too_new/assets/minecraft/" + path, "{}"); }
                    case 3 -> broken.put("assets/minecraft/" + path, text);
                    case 4 -> { twice.put("assets/minecraft/" + path, "{\"lower\":1}"); last.put("assets/minecraft/" + path, text); }
                }
            }
            if (one) continue;
            // What goes with a picture (how it moves, how it stretches) counts only from its own pack or one above.
            for (String path : own) if (has.contains(path + ".mcmeta") && !why.containsKey(path)) {
                replaces.put("assets/minecraft/" + path, "{\"bare\":1}"); why.put(path, "a pack replaces"); why.put(path + ".mcmeta", "a pack's picture without its card is still");
                break;
            }
            String added = kind + "/of_a_pack" + end, deeper = kind + "/deeper/of_a_pack" + end, shouted = kind + "/Of_A_Pack" + end;
            replaces.put("assets/minecraft/" + added, "{\"added\":1}"); why.put(added, "a pack adds");
            replaces.put("assets/minecraft/" + deeper, "{\"deeper\":1}"); why.put(deeper, "a pack adds in a folder of its own");
            replaces.put("assets/minecraft/" + shouted, "{}"); why.put(shouted, "a name with capitals is left out");
            replaces.put("assets/of_a_pack/" + added, "{\"space\":1}"); why.put("of_a_pack:" + added, "a pack adds in a name space of its own");
        }
        var english = new TreeMap<>(words(alone)); var keys = List.copyOf(english.keySet());
        replaces.put("assets/minecraft/lang/en_us.json", "{\"" + keys.get(0) + "\":\"replaced \u00e9 \u2603\",\"of.a.pack\":\"added %s\",\"of.a.pack.number\":\"%1$.2f of %d\"}");
        why.put(keys.get(0), "a pack replaces"); why.put("of.a.pack", "a pack adds"); why.put("of.a.pack.number", "number formats become words");
        over.put("newer/assets/minecraft/lang/en_us.json", "{\"" + keys.get(2) + "\":\"newer\"}"); why.put(keys.get(2), "a pack's part for this version replaces");
        broken.put("assets/minecraft/lang/en_us.json", "{\"" + keys.get(3) + "\":\"broken\"}"); why.put(keys.get(3), "a pack without its card is left out");
        twice.put("assets/minecraft/lang/en_us.json", "{\"" + keys.get(4) + "\":\"lower\"}"); last.put("assets/minecraft/lang/en_us.json", "{\"" + keys.get(4) + "\":\"higher\"}"); why.put(keys.get(4), "the higher of two packs counts");

        String card = "\"pack\":{\"pack_format\":34,\"description\":\"asked\"}";
        replaces.put("pack.mcmeta", "{" + card + "}"); twice.put("pack.mcmeta", "{" + card + "}"); last.put("pack.mcmeta", "{\"pack\":{\"pack_format\":15,\"description\":\"older\"}}");
        broken.put("pack.mcmeta", "{\"pack\":{\"description\":\"no version\"}}");
        over.put("pack.mcmeta", "{" + card + ",\"overlays\":{\"entries\":[{\"formats\":[30,40],\"directory\":\"newer\"},{\"formats\":[90,99],\"directory\":\"too_new\"}]}}");
        var filters = new StringJoiner(","); for (String path : takes) filters.add("{\"namespace\":\"minecraft\",\"path\":\"" + path.replace(".", "\\\\.") + "\"}");
        var filter = new TreeMap<>(Map.of("pack.mcmeta", "{" + card + ",\"filter\":{\"block\":[" + filters + "]}}"));

        var packs = new ArrayList<byte[]>(); var open = new ArrayList<net.minecraft.server.packs.PackResources>(List.of(jar));
        int n = 0;
        for (var what : List.of(replaces, filter, over, broken, twice, last)) {
            Path at = AT.resolve(n++ + ".zip");
            try (var zip = new java.util.zip.ZipOutputStream(Files.newOutputStream(at))) {
                for (var e : what.entrySet()) { var entry = new java.util.zip.ZipEntry(e.getKey()); entry.setTime(0); zip.putNextEntry(entry); zip.write(e.getValue().getBytes("UTF-8")); }
            }
            packs.add(Files.readAllBytes(at));
            var pack = net.minecraft.server.packs.repository.Pack.readMetaAndCreate(place("file/" + at.getFileName()), new net.minecraft.server.packs.FilePackResources.FileResourcesSupplier(at), PackType.CLIENT_RESOURCES, new net.minecraft.server.packs.PackSelectionConfig(false, net.minecraft.server.packs.repository.Pack.Position.TOP, false));
            if (pack != null) open.add(pack.open());
            System.out.println("pack " + at.getFileName() + (pack == null ? " is not listed" : " is " + pack.getCompatibility()));
        }
        var under = new MultiPackResourceManager(PackType.CLIENT_RESOURCES, open);

        var asks = new ByteArrayOutputStream(); var asked = new DataOutputStream(asks);
        var says = new ByteArrayOutputStream(); var said = new DataOutputStream(says);
        asked.writeByte(packs.size()); for (byte[] p : packs) { asked.writeInt(p.length); asked.write(p); }
        asked.writeByte(KINDS.length); said.writeByte(KINDS.length);
        for (String kind : KINDS) {
            asked.writeUTF(kind); said.writeUTF(kind);
            var before = held(alone, kind); var after = held(under, kind);
            said.writeInt(before.size()); for (var e : before.entrySet()) { said.writeUTF(e.getKey()); said.write(e.getValue()); }
            // What packs did: each file that is otherwise than before, and each that a pack tried to change and could not.
            var changed = new TreeSet<String>();
            for (String path : after.keySet()) if (!Arrays.equals(before.get(path), after.get(path))) changed.add(path);
            for (String path : before.keySet()) if (!after.containsKey(path)) changed.add(path);
            for (String path : why.keySet()) if (kind.equals("lang") ? !path.contains("/") && !KIND_FILES.contains(path) : path.substring(path.indexOf(':') + 1).startsWith(kind + "/") || path.equals(kind)) changed.add(path);
            said.writeInt(changed.size());
            for (String path : changed) {
                if (path.endsWith(".mcmeta") && why.containsKey(path.substring(0, path.length() - 7))) why.putIfAbsent(path, "a pack's picture without its card is still");
                if (!why.containsKey(path)) throw new IllegalStateException(kind + " has " + path + " otherwise and no pack touched it");
                said.writeUTF(path); said.writeUTF(why.get(path)); said.writeBoolean(after.containsKey(path)); if (after.containsKey(path)) said.write(after.get(path));
            }
            System.out.println(kind + ": " + before.size() + " held, " + changed.size() + " touched");
        }
        AskEntities.write(Path.of(args[0], "packs.asked.gz"), asks); AskEntities.write(Path.of(args[0], "packs.said.gz"), says);
        System.exit(0);
    }

    static final Set<String> KIND_FILES = Set.of("gpu_warnlist.json", "regional_compliancies.json", "sounds.json");
    static net.minecraft.server.packs.PackLocationInfo place(String id) { return new net.minecraft.server.packs.PackLocationInfo(id, net.minecraft.network.chat.Component.literal(id), net.minecraft.server.packs.repository.PackSource.DEFAULT, Optional.empty()); }
    static String name(ResourceLocation at) { return at.getNamespace().equals("minecraft") ? at.getPath() : at.toString(); }
    static Map<String, net.minecraft.server.packs.resources.Resource> listed(MultiPackResourceManager all, String kind) throws IOException {
        var out = new TreeMap<String, net.minecraft.server.packs.resources.Resource>();
        if (kind.contains(".")) all.getResource(ResourceLocation.withDefaultNamespace(kind)).ifPresent(r -> out.put(kind, r));
        else for (var e : all.listResources(kind, at -> true).entrySet()) {
            out.put(name(e.getKey()), e.getValue());
            var card = e.getKey().withSuffix(".mcmeta");
            if (e.getValue().metadata() != net.minecraft.server.packs.resources.ResourceMetadata.EMPTY) out.put(name(card), all.getResource(card).get());
        }
        return out;
    }
    static Map<String, String> words(MultiPackResourceManager all) throws Exception { return (Map<String, String>) Vanilla.get(net.minecraft.client.resources.language.ClientLanguage.loadFrom(all, List.of("en_us"), false), net.minecraft.client.resources.language.ClientLanguage.class, "storage"); }
    /** How long each is, and the start of its SHA-1. English is held as words, not as a file. */
    static TreeMap<String, byte[]> held(MultiPackResourceManager all, String kind) throws Exception {
        var out = new TreeMap<String, byte[]>();
        if (kind.equals("lang")) for (var e : words(all).entrySet()) out.put(e.getKey(), sum(e.getValue().getBytes("UTF-8")));
        else for (var e : listed(all, kind).entrySet()) try (var in = e.getValue().open()) { out.put(e.getKey(), sum(in.readAllBytes())); }
        return out;
    }
    static byte[] sum(byte[] b) throws Exception { return java.nio.ByteBuffer.allocate(12).putInt(b.length).put(java.security.MessageDigest.getInstance("SHA-1").digest(b), 0, 8).array(); }
}
