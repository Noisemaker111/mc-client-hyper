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
