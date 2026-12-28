import com.mojang.blaze3d.vertex.PoseStack;
import com.mojang.blaze3d.vertex.VertexConsumer;
import java.io.*;
import java.nio.file.*;
import java.util.*;
import java.util.zip.GZIPOutputStream;
import net.minecraft.client.renderer.ItemBlockRenderTypes;
import net.minecraft.client.renderer.RenderType;
import net.minecraft.client.renderer.block.BlockRenderDispatcher;
import net.minecraft.client.renderer.block.LiquidBlockRenderer;
import net.minecraft.client.renderer.block.model.BakedQuad;
import net.minecraft.client.renderer.texture.TextureAtlas;
import net.minecraft.client.renderer.texture.TextureAtlasSprite;
import net.minecraft.core.BlockPos;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.util.RandomSource;
import java.nio.file.Path;
import net.minecraft.world.level.block.*;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.BlockStateProperties;

/** Every quad vanilla's chunk builder draws for the asked blocks: BlockRenderDispatcher.renderBatched and renderLiquid. */
final class AskBlocks {
    static final List<World> worlds = new ArrayList<>();
    static final Map<TextureAtlasSprite, Integer> sprites = new LinkedHashMap<>();
    static List<RenderType> layers() { return List.of(RenderType.solid(), RenderType.cutoutMipped(), RenderType.cutout(), RenderType.translucent(), RenderType.tripwire()); }

    public static void main(String[] args) throws Exception {
        Vanilla.start();
        everyState();
        crowded(); settings();
        biomes();
        fluids();
        terrain();
        try (DataOutputStream asked = gzip(args[0] + "/blocks.asked.gz"); DataOutputStream said = gzip(args[0] + "/blocks.said.gz")) { write(asked, said); }
        System.exit(0);
    }

    static DataOutputStream gzip(String file) throws IOException {
        return new DataOutputStream(new BufferedOutputStream(new GZIPOutputStream(new FileOutputStream(file)) {{ def.setLevel(9); }}));
    }

    // ---- the questions ----

    static boolean drawn(BlockState s) { return s.getRenderShape() == RenderShape.MODEL || !s.getFluidState().isEmpty(); }

    /** Every state that is not air, each alone in daylight, three blocks apart, in sections far and near of zero. */
    static void everyState() {
        World w = null;
        int n = 0;
        for (BlockState s : Block.BLOCK_STATE_REGISTRY) {
            if (s.isAir()) continue; // what is never drawn (a barrier, a moving piston) is asked too: nothing may be there
            if (n % 125 == 0) worlds.add(w = new World("alone", n / 125 % 7 * 9 - 30, n / 125 % 5 + 3, n / 125 % 11 * 13 - 60, 1, 1, 1));
            int i = n++ % 125;
            BlockPos p = w.local(1 + i % 5 * 3, 1 + i / 25 * 3, 1 + i / 5 % 5 * 3);
            w.put(p, s); w.ask(p);
        }
    }

    /** Every block (and four of its states) among random neighbours under uneven light: culling, shade and light. */
    static void crowded() { crowded(1211, 5, b -> true, w -> {}); }
    static void crowded(int seed, int each, java.util.function.Predicate<Block> which, java.util.function.Consumer<World> set) {
        BlockState[] around = { Blocks.AIR.defaultBlockState(), Blocks.AIR.defaultBlockState(), Blocks.AIR.defaultBlockState(), Blocks.STONE.defaultBlockState(), Blocks.STONE.defaultBlockState(),
            Blocks.OAK_LEAVES.defaultBlockState(), Blocks.GLASS.defaultBlockState(), Blocks.WATER.defaultBlockState(), Blocks.STONE_SLAB.defaultBlockState(), Blocks.OAK_LOG.defaultBlockState(), Blocks.DIRT_PATH.defaultBlockState(), Blocks.TINTED_GLASS.defaultBlockState(), Blocks.GLOWSTONE.defaultBlockState(), Blocks.SHORT_GRASS.defaultBlockState() };
        Random r = new Random(seed);
        World w = null;
        int n = 0;
        for (Block b : BuiltInRegistries.BLOCK) {
            List<BlockState> all = b.getStateDefinition().getPossibleStates();
            if (!which.test(b)) continue;
            for (int k = 0; k < each; k++) {
                BlockState s = k == 0 ? b.defaultBlockState() : all.get(r.nextInt(all.size()));
                if (!drawn(s)) continue;
                if (n % 27 == 0) { if (w != null) w.shadeLight(r); worlds.add(w = new World("crowded", n / 27 % 5 - 2, n / 27 % 7 - 3, n / 27 % 3 - 1, 1, 1, 1)); set.accept(w); }
                int i = n++ % 27, x = 2 + i % 3 * 5, y = 2 + i / 9 * 5, z = 2 + i / 3 % 3 * 5;
                for (int dy = -1; dy < 2; dy++) for (int dz = -1; dz < 2; dz++) for (int dx = -1; dx < 2; dx++)
                    w.put(w.local(x + dx, y + dy, z + dz), r.nextInt(6) == 0 ? s : around[r.nextInt(around.length)]);
                BlockPos p = w.local(x, y, z);
                w.put(p, s); w.ask(p);
            }
        }
        w.shadeLight(r);
    }

    /** The same crowds with the video settings that change what a block looks like. */
    static void settings() {
        crowded(77, 1, b -> true, w -> w.set(true, false, 2));
        crowded(78, 6, b -> b instanceof LeavesBlock, w -> w.set(false, true, 2));
    }

    /** Tinted blocks in every biome, and across the borders of mixed ones. */
    static void biomes() {
        BlockState[] tinted = { Blocks.GRASS_BLOCK.defaultBlockState(), Blocks.OAK_LEAVES.defaultBlockState(), Blocks.WATER.defaultBlockState(), Blocks.SHORT_GRASS.defaultBlockState(), Blocks.VINE.defaultBlockState().setValue(VineBlock.NORTH, true),
            Blocks.BIRCH_LEAVES.defaultBlockState(), Blocks.SPRUCE_LEAVES.defaultBlockState(), Blocks.MANGROVE_LEAVES.defaultBlockState(), Blocks.SUGAR_CANE.defaultBlockState(), Blocks.LILY_PAD.defaultBlockState(), Blocks.LARGE_FERN.defaultBlockState(), Blocks.PINK_PETALS.defaultBlockState(), Blocks.POTTED_FERN.defaultBlockState(), Blocks.WATER_CAULDRON.defaultBlockState(), Blocks.CHERRY_LEAVES.defaultBlockState(), Blocks.JUNGLE_LEAVES.defaultBlockState() };
        World.biomeId("plains");
        for (int b = 0; b < World.biomes.size(); b++) {
            World w = new World("biome " + World.biomes.get(b).key().location().getPath(), b * 3 - 40, 4, 7 - b * 5, 1, 1, 1);
            Arrays.fill(w.biome, (byte) b);
            for (int i = 0; i < tinted.length; i++) { BlockPos p = w.local(1 + i % 4 * 4, 8, 1 + i / 4 * 4); w.put(p, tinted[i]); w.ask(p); }
            worlds.add(w);
        }
        Random r = new Random(64);
        for (int k = 0; k < 10; k++) {
            World w = new World("biome border", k * 5 - 12, 4, 3 - k * 7, 3, 1, 3).set(false, false, k < 6 ? 2 : new int[] { 0, 1, 4, 7 }[k - 6]);
            int[] mix = { r.nextInt(World.biomes.size()), r.nextInt(World.biomes.size()), World.biomeId("swamp"), World.biomeId("plains") };
            for (int i = 0; i < w.biome.length; i++) w.biome[i] = (byte) mix[(int) (Math.abs(Math.sin(i % 12 * 0.7 + k) + Math.cos(i / 12 % 12 * 0.9)) * 1.99) % 4];
            for (int z = 16; z < 32; z++) for (int x = 16; x < 32; x++) { BlockPos p = w.local(x, 6, z); w.put(p, tinted[(x * 7 + z * 3) % 3]); w.ask(p); }
            worlds.add(w);
        }
    }

    /** Water and lava of every level beside each other, walls, air and waterlogged blocks. */
    static void fluids() {
        BlockState[] around = { Blocks.AIR.defaultBlockState(), Blocks.AIR.defaultBlockState(), Blocks.STONE.defaultBlockState(), Blocks.OAK_LEAVES.defaultBlockState(), Blocks.GLASS.defaultBlockState(), Blocks.ICE.defaultBlockState(), Blocks.STONE_SLAB.defaultBlockState(),
            Blocks.STONE_SLAB.defaultBlockState().setValue(BlockStateProperties.WATERLOGGED, true), Blocks.OAK_FENCE.defaultBlockState().setValue(BlockStateProperties.WATERLOGGED, true), Blocks.SEAGRASS.defaultBlockState(), Blocks.KELP_PLANT.defaultBlockState() };
        Random r = new Random(88);
        for (int k = 0; k < 8; k++) {
            World w = new World("fluid", k - 4, 3, 4 - k, 1, 1, 1);
            Block fluid = k % 4 == 3 ? Blocks.LAVA : Blocks.WATER;
            for (int y = 3; y < 13; y++) for (int z = 2; z < 14; z++) for (int x = 2; x < 14; x++) {
                int roll = r.nextInt(10);
                w.put(w.local(x, y, z), roll < 6 ? fluid.defaultBlockState().setValue(LiquidBlock.LEVEL, k % 2 == 0 && roll < 4 ? 0 : r.nextInt(16)) : around[r.nextInt(around.length)]);
            }
            w.shadeLight(r);
            for (int y = 4; y < 12; y++) for (int z = 3; z < 13; z++) for (int x = 3; x < 13; x++) { BlockPos p = w.local(x, y, z); if (!w.getFluidState(p).isEmpty()) w.ask(p); }
            worlds.add(w);
        }
    }

    /** Hills, trees, plants and a pond over 2x2x2 sections: what a player stands in, chunk borders and all. */
    static void terrain() {
        Random r = new Random(2024);
        Block[][] kinds = { { Blocks.OAK_LOG, Blocks.OAK_LEAVES }, { Blocks.BIRCH_LOG, Blocks.BIRCH_LEAVES }, { Blocks.SPRUCE_LOG, Blocks.SPRUCE_LEAVES }, { Blocks.JUNGLE_LOG, Blocks.AZALEA_LEAVES } };
        Block[] plants = { Blocks.SHORT_GRASS, Blocks.FERN, Blocks.POPPY, Blocks.DANDELION, Blocks.OXEYE_DAISY, Blocks.AIR, Blocks.AIR, Blocks.AIR, Blocks.AIR };
        for (int k = 0; k < 4; k++) {
            World w = new World("terrain", k * 6 - 10, 3, k * -4 + 3, 2, 2, 2);
            for (int z = 0; z < 32; z++) for (int x = 0; x < 32; x++) {
                int top = 10 + (int) (3 * Math.sin(x * 0.25 + k) + 3 * Math.cos(z * 0.2 - k));
                for (int y = 0; y <= top; y++) w.put(w.local(x, y, z), (y == top ? (top < 9 ? Blocks.SAND : Blocks.GRASS_BLOCK) : y > top - 3 ? Blocks.DIRT : y % 5 == 1 ? Blocks.DEEPSLATE : Blocks.STONE).defaultBlockState());
                for (int y = top + 1; y < 10; y++) w.put(w.local(x, y, z), Blocks.WATER.defaultBlockState());
                if (top >= 10) w.put(w.local(x, top + 1, z), plants[r.nextInt(plants.length)].defaultBlockState());
            }
            for (int[] t : new int[][] { { 8, 9 }, { 17, 15 }, { 23, 24 }, { 6, 25 } }) {
                int base = 10 + (int) (3 * Math.sin(t[0] * 0.25 + k) + 3 * Math.cos(t[1] * 0.2 - k));
                for (int y = 3; y < 7; y++) for (int z = -2; z < 3; z++) for (int x = -2; x < 3; x++)
                    if (Math.abs(x) + Math.abs(z) < (y > 4 ? 3 : 4)) w.put(w.local(t[0] + x, base + y, t[1] + z), kinds[k][1].defaultBlockState());
                for (int y = 1; y < 6; y++) w.put(w.local(t[0], base + y, t[1]), kinds[k][0].defaultBlockState());
            }
            w.shadeLight(r);
            for (int y = 3; y < 29; y++) for (int z = 2; z < 30; z++) for (int x = 2; x < 30; x++) {
                BlockPos p = w.local(x, y, z);
                BlockState s = w.getBlockState(p);
                boolean leaf = s.getBlock() instanceof LeavesBlock;
                if (!s.isAir() && (leaf || (x * 31 + z * 17 + y * 7) % 5 == 0)) w.ask(p);
            }
            worlds.add(w);
        }
    }

    // ---- vanilla's answers ----

    static final class Quad { int sprite, layer, dir, kind; float[] pos = new float[12], uv = new float[8], shade = new float[4]; int[] light = new int[4]; int tint; }

    /** Takes what the renderers hand to the vertex buffer, keeping shade, tint and light apart. */
    static final class Taker implements VertexConsumer {
        final List<Quad> quads = new ArrayList<>();
        int layer, kind, v;
        BlockPos at;
        Quad now;
        List<TextureAtlasSprite> candidates;

        @Override public void putBulkData(PoseStack.Pose pose, BakedQuad q, float[] shade, float r, float g, float b, float a, int[] light, int overlay, boolean own) {
            Quad o = new Quad();
            o.sprite = sprites.computeIfAbsent(q.getSprite(), s -> sprites.size());
            o.layer = layer; o.kind = 0; o.dir = q.getDirection().ordinal();
            o.tint = Math.round(r * 255) << 16 | Math.round(g * 255) << 8 | Math.round(b * 255);
            int[] d = q.getVertices();
            for (int i = 0; i < 4; i++) {
                org.joml.Vector3f p = pose.pose().transformPosition(Float.intBitsToFloat(d[i * 8]), Float.intBitsToFloat(d[i * 8 + 1]), Float.intBitsToFloat(d[i * 8 + 2]), new org.joml.Vector3f());
                o.pos[i * 3] = p.x; o.pos[i * 3 + 1] = p.y; o.pos[i * 3 + 2] = p.z;
                uv(o, i, q.getSprite(), Float.intBitsToFloat(d[i * 8 + 4]), Float.intBitsToFloat(d[i * 8 + 5]));
                o.shade[i] = shade[i]; o.light[i] = light[i];
            }
            quads.add(o);
        }

        static void uv(Quad o, int i, TextureAtlasSprite s, float u, float v) {
            o.uv[i * 2] = (u - s.getU0()) / (s.getU1() - s.getU0());
            o.uv[i * 2 + 1] = (v - s.getV0()) / (s.getV1() - s.getV0());
        }

        // The fluid renderer writes loose vertices, with shade already in the colour.
        float[] rgb = new float[3];
        @Override public VertexConsumer addVertex(float x, float y, float z) {
            if (v == 0) { now = new Quad(); now.kind = 1; now.layer = layer; }
            now.pos[v * 3] = x - (at.getX() & 15); now.pos[v * 3 + 1] = y - (at.getY() & 15); now.pos[v * 3 + 2] = z - (at.getZ() & 15);
            return this;
        }
        @Override public VertexConsumer setColor(int r, int g, int b, int a) { now.shade[v] = 1; now.tint = r << 16 | g << 8 | b; return this; }
        @Override public VertexConsumer setUv(float u, float w) { now.uv[v * 2] = u; now.uv[v * 2 + 1] = w; return this; }
        @Override public VertexConsumer setUv1(int u, int w) { return this; }
        @Override public VertexConsumer setUv2(int u, int w) { now.light[v] = u | w << 16; return this; }
        @Override public VertexConsumer setNormal(float x, float y, float z) {
            if (++v == 4) {
                v = 0;
                float mu = 0, mv = 0;
                for (int i = 0; i < 4; i++) { mu += now.uv[i * 2] / 4; mv += now.uv[i * 2 + 1] / 4; }
                for (TextureAtlasSprite s : candidates) if (mu > s.getU0() && mu < s.getU1() && mv > s.getV0() && mv < s.getV1()) {
                    now.sprite = sprites.computeIfAbsent(s, t -> sprites.size());
                    for (int i = 0; i < 4; i++) uv(now, i, s, now.uv[i * 2], now.uv[i * 2 + 1]);
                }
                quads.add(now);
            }
            return this;
        }
    }

    /** Whether a block entity renderer draws more of this block than its model: those quads are asked elsewhere. */
    static boolean byRenderer(BlockState s, BlockPos p) {
        if (!(s.getBlock() instanceof EntityBlock e)) return false;
        var be = e.newBlockEntity(p, s);
        return be != null && ((Map<?, ?>) Vanilla.get(null, net.minecraft.client.renderer.blockentity.BlockEntityRenderers.class, "PROVIDERS")).containsKey(be.getType());
    }

    static boolean holes(TextureAtlasSprite s) {
        for (int y = 0; y < s.contents().height(); y++) for (int x = 0; x < s.contents().width(); x++) if (s.contents().isTransparent(0, x, y)) return true;
        return false;
    }

    static void write(DataOutputStream asked, DataOutputStream out) throws Exception {
        BlockRenderDispatcher draw = new BlockRenderDispatcher(Vanilla.shaper, null, Vanilla.blockColors);
        LiquidBlockRenderer liquid = (LiquidBlockRenderer) Vanilla.get(draw, BlockRenderDispatcher.class, "liquidBlockRenderer");
        var blocks = Vanilla.atlases.get(TextureAtlas.LOCATION_BLOCKS);
        List<TextureAtlasSprite> fluidSprites = new ArrayList<>();
        for (String s : new String[] { "lava_still", "lava_flow", "water_still", "water_flow", "water_overlay" }) fluidSprites.add(blocks.get(net.minecraft.resources.ResourceLocation.withDefaultNamespace("block/" + s)));
        Vanilla.set(liquid, LiquidBlockRenderer.class, "waterOverlay", fluidSprites.get(4));
        TextureAtlasSprite[] lava = (TextureAtlasSprite[]) Vanilla.get(liquid, LiquidBlockRenderer.class, "lavaIcons"), water = (TextureAtlasSprite[]) Vanilla.get(liquid, LiquidBlockRenderer.class, "waterIcons");
        lava[0] = fluidSprites.get(0); lava[1] = fluidSprites.get(1); water[0] = fluidSprites.get(2); water[1] = fluidSprites.get(3);

        ByteArrayOutputStream body = new ByteArrayOutputStream();
        DataOutputStream o = new DataOutputStream(body);
        RandomSource random = RandomSource.create();
        int blocksAsked = 0, quads = 0;
        asked.writeInt(worlds.size());
        o.writeInt(worlds.size());
        var options = net.minecraft.client.Minecraft.getInstance().options;
        for (World w : worlds) {
            w.write(asked);
            Vanilla.set(options.ambientOcclusion(), net.minecraft.client.OptionInstance.class, "value", !w.flat);
            Vanilla.set(options.biomeBlendRadius(), net.minecraft.client.OptionInstance.class, "value", w.blend);
            ItemBlockRenderTypes.setFancy(!w.fast);
            o.writeUTF(w.name); o.writeUTF(w.settings()); o.writeInt(w.cx); o.writeInt(w.sy); o.writeInt(w.cz); o.writeByte(w.nx); o.writeByte(w.ny); o.writeByte(w.nz); o.writeInt(w.asked.size());
            for (BlockPos p : w.asked) {
                BlockState s = w.getBlockState(p);
                Taker t = new Taker();
                t.at = p; t.candidates = fluidSprites;
                if (!s.getFluidState().isEmpty()) {
                    t.layer = layers().indexOf(ItemBlockRenderTypes.getRenderLayer(s.getFluidState()));
                    draw.renderLiquid(p, w, t, s, s.getFluidState());
                }
                if (s.getRenderShape() == RenderShape.MODEL) {
                    t.layer = layers().indexOf(ItemBlockRenderTypes.getChunkRenderType(s));
                    draw.renderBatched(s, p, w, new PoseStack(), t, true, random);
                }
                o.writeShort(p.getX() - w.cx * 16); o.writeShort(p.getY() - w.sy * 16); o.writeShort(p.getZ() - w.cz * 16);
                o.writeShort(Block.getId(s));
                o.writeByte(byRenderer(s, p) ? 1 : 0);
                o.writeShort(t.quads.size());
                for (Quad q : t.quads) {
                    o.writeShort(q.sprite); o.writeByte(q.layer); o.writeByte(q.kind); o.writeByte(q.tint >> 16); o.writeByte(q.tint >> 8); o.writeByte(q.tint);
                    for (float f : q.pos) o.writeShort(Math.round(f * 2048));
                    for (float f : q.uv) o.writeShort(Math.round(f * 4096));
                    for (float f : q.shade) o.writeByte(Math.round(f * 255));
                    for (int l : q.light) { o.writeByte(l >> 16 & 255); o.writeByte(l & 255); }
                }
                blocksAsked++; quads += t.quads.size();
            }
        }
        // Names: every block state's block, sprites, and biomes in the order of their numbers.
        o.writeShort(Block.BLOCK_STATE_REGISTRY.size());
        for (BlockState s : Block.BLOCK_STATE_REGISTRY) o.writeShort(BuiltInRegistries.BLOCK.getId(s.getBlock()));
        o.writeShort(BuiltInRegistries.BLOCK.size());
        for (Block b : BuiltInRegistries.BLOCK) o.writeUTF(BuiltInRegistries.BLOCK.getKey(b).getPath());
        o.writeShort(sprites.size());
        for (TextureAtlasSprite s : sprites.keySet()) { o.writeUTF(s.contents().name().getPath()); o.writeByte(holes(s) ? 1 : 0); }
        o.writeByte(World.biomes.size());
        for (var b : World.biomes) o.writeUTF(b.key().location().getPath());
        out.write(body.toByteArray());
        System.out.println("blocks asked " + blocksAsked + ", quads " + quads + ", raw " + body.size());
    }
}

/** Light after a block changes: vanilla's own light engine over a small world, asked cell by cell around every kind of block. */
final class Lit implements net.minecraft.world.level.chunk.LightChunkGetter {
    static final int WIDE = 48, HIGH = 64, GROUND = 8;
    final BlockState[] states = new BlockState[WIDE * WIDE * HIGH];
    final Column[] columns = new Column[9];
    final net.minecraft.world.level.lighting.LevelLightEngine light;

    final class Column implements net.minecraft.world.level.chunk.LightChunk {
        final int cx, cz;
        final net.minecraft.world.level.lighting.ChunkSkyLightSources sky = new net.minecraft.world.level.lighting.ChunkSkyLightSources(net.minecraft.world.level.LevelHeightAccessor.create(0, HIGH));
        Column(int cx, int cz) { this.cx = cx; this.cz = cz; }
        @Override public void findBlockLightSources(java.util.function.BiConsumer<BlockPos, BlockState> found) {}
        @Override public net.minecraft.world.level.lighting.ChunkSkyLightSources getSkyLightSources() { return sky; }
        @Override public net.minecraft.world.level.block.entity.BlockEntity getBlockEntity(BlockPos p) { return null; }
        @Override public BlockState getBlockState(BlockPos p) { return state(cx * 16 + (p.getX() & 15), p.getY(), cz * 16 + (p.getZ() & 15)); }
        @Override public net.minecraft.world.level.material.FluidState getFluidState(BlockPos p) { return getBlockState(p).getFluidState(); }
        @Override public int getHeight() { return HIGH; }
        @Override public int getMinBuildHeight() { return 0; }
    }

    static int at(int x, int y, int z) { return (y * WIDE + z) * WIDE + x; }
    BlockState state(int x, int y, int z) { return y < 0 || y >= HIGH ? Blocks.VOID_AIR.defaultBlockState() : states[at(x, y, z)]; }
    @Override public net.minecraft.world.level.chunk.LightChunk getChunkForLighting(int cx, int cz) { return cx < 0 || cz < 0 || cx > 2 || cz > 2 ? null : columns[cz * 3 + cx]; }
    @Override public net.minecraft.world.level.BlockGetter getLevel() { return net.minecraft.world.level.EmptyBlockGetter.INSTANCE; }

    /** Air over stone, under an open sky. */
    Lit() {
        for (int i = 0; i < states.length; i++) states[i] = (i / (WIDE * WIDE) < GROUND ? Blocks.STONE : Blocks.AIR).defaultBlockState();
        for (int i = 0; i < 9; i++) {
            columns[i] = new Column(i % 3, i / 3);
            for (int c = 0; c < 256; c++) columns[i].sky.update(columns[i], c & 15, GROUND - 1, c >> 4);
        }
        light = new net.minecraft.world.level.lighting.LevelLightEngine(this, true, true);
        for (var c : columns) for (int s = 0; s < HIGH / 16; s++) light.updateSectionStatus(net.minecraft.core.SectionPos.of(c.cx, s, c.cz), false);
        for (var c : columns) { var p = new net.minecraft.world.level.ChunkPos(c.cx, c.cz); light.setLightEnabled(p, true); light.propagateLightSources(p); }
        light.runLightUpdates();
    }

    /** As `LevelChunk.setBlockState` tells the light engine. */
    void put(int x, int y, int z, BlockState now) {
        BlockState was = state(x, y, z);
        states[at(x, y, z)] = now;
        if (!net.minecraft.world.level.lighting.LightEngine.hasDifferentLightProperties(getLevel(), BlockPos.ZERO, was, now)) return;
        var column = columns[(z >> 4) * 3 + (x >> 4)];
        column.sky.update(column, x & 15, y, z & 15);
        light.checkBlock(new BlockPos(x, y, z));
    }

    /** One step: what is changed, all at once, and the box whose light is then written down. */
    static int steps, cells;
    static DataOutputStream asked, said;
    void step(String thing, String check, int[] box, Object... puts) throws IOException {
        asked.writeShort(puts.length / 4);
        for (int i = 0; i < puts.length; i += 4) {
            asked.writeByte((Integer) puts[i]); asked.writeByte((Integer) puts[i + 1]); asked.writeByte((Integer) puts[i + 2]); asked.writeShort(Block.getId((BlockState) puts[i + 3]));
            put((Integer) puts[i], (Integer) puts[i + 1], (Integer) puts[i + 2], (BlockState) puts[i + 3]);
        }
        light.runLightUpdates();
        said.writeUTF(thing); said.writeUTF(check);
        for (int b : box) { asked.writeByte(b); said.writeByte(b); }
        var sky = light.getLayerListener(net.minecraft.world.level.LightLayer.SKY); var lamps = light.getLayerListener(net.minecraft.world.level.LightLayer.BLOCK);
        for (int y = box[1]; y < box[1] + box[4]; y++) for (int z = box[2]; z < box[2] + box[5]; z++) for (int x = box[0]; x < box[0] + box[3]; x++) {
            var p = new BlockPos(x, y, z);
            said.writeByte(sky.getLightValue(p) << 4 | lamps.getLightValue(p)); cells++;
        }
        steps++;
    }

    static BlockState pick(Random r) {
        return switch (r.nextInt(8)) {
            case 0, 1, 2 -> Blocks.AIR.defaultBlockState();
            case 3, 4 -> Blocks.STONE.defaultBlockState();
            case 5 -> Blocks.GLOWSTONE.defaultBlockState();
            default -> Block.stateById(r.nextInt(Block.BLOCK_STATE_REGISTRY.size()));
        };
    }

    public static void main(String[] args) throws Exception {
        Vanilla.start();
        var asks = new ByteArrayOutputStream(); asked = new DataOutputStream(asks);
        var says = new ByteArrayOutputStream(); said = new DataOutputStream(says);
        BlockState air = Blocks.AIR.defaultBlockState();
        // A stone hut where eight sections meet: six by four by six inside, one hole in its roof, a lamp in a corner.
        var hut = new Lit(); var build = new ArrayList<Object>();
        for (int y = 13; y < 19; y++) for (int z = 12; z < 20; z++) for (int x = 12; x < 20; x++)
            if ((y == 13 || y == 18 || z == 12 || z == 19 || x == 12 || x == 19) && !(x == 16 && y == 18 && z == 16)) build.addAll(List.of(x, y, z, Blocks.STONE.defaultBlockState()));
        build.addAll(List.of(13, 14, 13, Blocks.LANTERN.defaultBlockState()));
        int[] box = { 12, 13, 12, 8, 8, 8 };
        asked.writeByte(1); hut.step("a stone hut", "built", box, build.toArray());
        Random r = new Random(15);
        for (Block b : BuiltInRegistries.BLOCK) {
            var all = b.getStateDefinition().getPossibleStates();
            String name = BuiltInRegistries.BLOCK.getKey(b).getPath();
            var some = new LinkedHashSet<BlockState>(List.of(b.defaultBlockState())); for (int k = 0; k < 2; k++) some.add(all.get(r.nextInt(all.size())));
            for (BlockState s : some) {
                if (s.isAir()) continue;
                asked.writeByte(0); hut.step(name, "closing a hole in a roof", box, 16, 18, 16, s);
                asked.writeByte(0); hut.step(name, "taken out of the hole again", box, 16, 18, 16, air);
                asked.writeByte(0); hut.step(name, "set down beside a lamp", box, 14, 14, 13, s);
                asked.writeByte(0); hut.step(name, "taken away from the lamp again", box, 14, 14, 13, air);
            }
        }
        // Many changes at once, over chunk borders, and the light of the whole of it after each.
        for (int k = 0; k < 2; k++) {
            var world = new Lit();
            for (int n = 0; n < 8; n++) {
                var puts = new ArrayList<Object>();
                if (n % 3 == 0) { BlockState s = pick(r); int y = 10 + r.nextInt(30), x0 = 14 + r.nextInt(6), z0 = 14 + r.nextInt(6); for (int z = 0; z < 14; z++) for (int x = 0; x < 14; x++) puts.addAll(List.of(x0 + x, y, z0 + z, s)); }
                for (int i = 0; i < 40; i++) puts.addAll(List.of(14 + r.nextInt(20), 5 + r.nextInt(36), 14 + r.nextInt(20), pick(r)));
                asked.writeByte(n == 0 ? 1 : 0); world.step("many blocks at once, world " + (k + 1), "round " + (n + 1), new int[] { 0, 0, 0, WIDE, HIGH, WIDE }, puts.toArray());
            }
        }
        var q = new ByteArrayOutputStream(); new DataOutputStream(q).writeInt(steps); asks.writeTo(q);
        var o = new ByteArrayOutputStream(); new DataOutputStream(o).writeInt(steps); says.writeTo(o);
        AskEntities.write(Path.of(args[0]).resolve("light.asked.gz"), q); AskEntities.write(Path.of(args[0]).resolve("light.said.gz"), o);
        System.out.println("light steps " + steps + ", cells " + cells + ", raw " + o.size());
    }
}

/** What the card holds of every picture blocks are drawn with, tick after tick, and of its four smaller copies: `SpriteContents.uploadFirstFrame`, `SpriteTicker.tickAndUpload` and `MipmapGenerator`. */
final class Moving {
    static final int FAR = 1, SHARP = 2;

    /** Which pictures the chunk builder draws from afar by their smaller copies, and which it never does (`RenderType.cutout`). */
    static Map<TextureAtlasSprite, Integer> used() {
        var used = new IdentityHashMap<TextureAtlasSprite, Integer>();
        var blocks = Vanilla.atlases.get(TextureAtlas.LOCATION_BLOCKS);
        for (BlockState s : Block.BLOCK_STATE_REGISTRY) {
            if (s.getRenderShape() == RenderShape.MODEL) {
                int how = ItemBlockRenderTypes.getChunkRenderType(s) == RenderType.cutout() ? SHARP : FAR;
                var model = Vanilla.shaper.getBlockModel(s);
                var sides = new ArrayList<net.minecraft.core.Direction>(List.of(net.minecraft.core.Direction.values())); sides.add(null);
                for (int seed = 0; seed < 16; seed++) for (var side : sides) for (BakedQuad q : model.getQuads(s, side, RandomSource.create(seed * 7919L))) used.merge(q.getSprite(), how, (a, b) -> a | b);
            }
        }
        for (String s : new String[] { "lava_still", "lava_flow", "water_still", "water_flow", "water_overlay" }) used.merge(blocks.get(net.minecraft.resources.ResourceLocation.withDefaultNamespace("block/" + s)), FAR, (a, b) -> a | b);
        return used;
    }

    public static void main(String[] args) throws Exception {
        Vanilla.start();
        com.mojang.blaze3d.systems.RenderSystem.initRenderThread();
        var used = used();
        var asks = new ByteArrayOutputStream(); var asked = new DataOutputStream(asks);
        var says = new ByteArrayOutputStream(); var said = new DataOutputStream(says);
        var all = new TreeMap<String, TextureAtlasSprite>();
        for (var s : Vanilla.atlases.get(TextureAtlas.LOCATION_BLOCKS).values()) {
            var ticker = s.contents().createTicker();
            if (ticker != null || used.containsKey(s)) all.put(s.contents().name().getPath(), s);
        }
        asked.writeShort(all.size()); said.writeShort(all.size());
        int moments = 0;
        for (var e : all.entrySet()) {
            var c = e.getValue().contents();
            var ticker = c.createTicker();
            int wide = c.width(), high = c.height(), cycle = 0;
            if (ticker != null) for (Object f : (List<?>) Vanilla.get(Vanilla.get(c, net.minecraft.client.renderer.texture.SpriteContents.class, "animatedTexture"), Class.forName("net.minecraft.client.renderer.texture.SpriteContents$AnimatedTexture"), "frames"))
                cycle += Vanilla.UNSAFE.getInt(f, Vanilla.UNSAFE.objectFieldOffset(Vanilla.field(f.getClass(), "time")));
            // Every tick at first, then a few of each frame, until it has begun again.
            var ticks = new ArrayList<Integer>();
            for (int t = 0; t <= cycle + cycle / 3; t += t < 60 ? 1 : cycle < 700 ? 7 : 97) ticks.add(t);
            asked.writeUTF(e.getKey()); said.writeUTF(e.getKey());
            asked.writeByte(wide / 16); asked.writeByte(high / 16); said.writeByte(used.getOrDefault(e.getValue(), 0)); said.writeByte(ticker == null ? 0 : 1);
            asked.writeShort(ticks.size()); said.writeShort(ticks.size());
            org.lwjgl.opengl.GL11.cardWide = wide;
            byte[][] card = org.lwjgl.opengl.GL11.card = new byte[5][];
            for (int l = 0; l < 5; l++) card[l] = new byte[(wide >> l) * (high >> l) * 4];
            c.uploadFirstFrame(0, 0);
            int now = 0;
            for (int t : ticks) {
                for (; now < t; now++) ticker.tickAndUpload(0, 0);
                asked.writeShort(t); said.writeShort(t);
                for (byte[] level : card) sum(said, level);
                moments++;
            }
            org.lwjgl.opengl.GL11.card = null;
        }
        AskEntities.write(Path.of(args[0]).resolve("textures.asked.gz"), asks); AskEntities.write(Path.of(args[0]).resolve("textures.said.gz"), says);
        System.out.println("pictures " + all.size() + ", moments " + moments + ", raw " + says.size());
    }

    /** A picture as numbers: its fingerprint, which tells whether two are the same to the last bit, and its mean colour, which tells how far apart they are. */
    static void sum(DataOutputStream out, byte[] pixels) throws IOException {
        int print = 0x811c9dc5; long[] mean = new long[4];
        for (int i = 0; i < pixels.length; i++) { print = (print ^ pixels[i] & 255) * 16777619; mean[i & 3] += pixels[i] & 255; }
        out.writeInt(print);
        for (long m : mean) out.writeByte((int) (m * 4 / pixels.length)); // four numbers to a pixel
    }
}
