import java.io.PrintStream;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.function.BiConsumer;
import net.minecraft.SharedConstants;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.SectionPos;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.BlockGetter;
import net.minecraft.world.level.ChunkPos;
import net.minecraft.world.level.EmptyBlockGetter;
import net.minecraft.world.level.LevelHeightAccessor;
import net.minecraft.world.level.LightLayer;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.chunk.LightChunk;
import net.minecraft.world.level.chunk.LightChunkGetter;
import net.minecraft.world.level.lighting.ChunkSkyLightSources;
import net.minecraft.world.level.lighting.LevelLightEngine;
import net.minecraft.world.level.lighting.LightEngine;
import net.minecraft.world.level.material.FluidState;
import net.minecraft.world.phys.shapes.Shapes;
import net.minecraft.world.phys.shapes.VoxelShape;

/** What each block state does to light passing through it, written as Blood. */
public final class DumpLight {
    static final int COLUMNS = 3, HEIGHT = 64, GROUND = 8, ROUNDS = 48;

    /** A small world of air over stone, lit by vanilla's own engine. */
    static final class Room implements LightChunkGetter {
        final BlockState[] states = new BlockState[COLUMNS * 16 * COLUMNS * 16 * HEIGHT];
        final Column[] columns = new Column[COLUMNS * COLUMNS];
        final LevelLightEngine light;
        long seed = 1;

        final class Column implements LightChunk {
            final int cx, cz;
            final ChunkSkyLightSources sky;
            Column(int cx, int cz) { this.cx = cx; this.cz = cz; sky = new ChunkSkyLightSources(LevelHeightAccessor.create(0, HEIGHT)); }
            public void findBlockLightSources(BiConsumer<BlockPos, BlockState> found) {}
            public ChunkSkyLightSources getSkyLightSources() { return sky; }
            public BlockEntity getBlockEntity(BlockPos p) { return null; }
            public BlockState getBlockState(BlockPos p) { return state(cx * 16 + (p.getX() & 15), p.getY(), cz * 16 + (p.getZ() & 15)); }
            public FluidState getFluidState(BlockPos p) { return getBlockState(p).getFluidState(); }
            public int getHeight() { return HEIGHT; }
            public int getMinBuildHeight() { return 0; }
        }

        Room() {
            for (int i = 0; i < states.length; i++) states[i] = (i / (COLUMNS * COLUMNS * 256) < GROUND ? Blocks.STONE : Blocks.AIR).defaultBlockState();
            for (int i = 0; i < columns.length; i++) {
                columns[i] = new Column(i % COLUMNS, i / COLUMNS);
                for (int c = 0; c < 256; c++) columns[i].sky.update(columns[i], c & 15, GROUND - 1, c >> 4);
            }
            light = new LevelLightEngine(this, true, true);
            for (var c : columns) for (int s = 0; s < HEIGHT / 16; s++) light.updateSectionStatus(SectionPos.of(c.cx, s, c.cz), false);
            for (var c : columns) { light.setLightEnabled(new ChunkPos(c.cx, c.cz), true); light.propagateLightSources(new ChunkPos(c.cx, c.cz)); }
            light.runLightUpdates();
        }

        static int at(int x, int y, int z) { return (y * COLUMNS * 16 + z) * COLUMNS * 16 + x; }
        BlockState state(int x, int y, int z) { return y < 0 || y >= HEIGHT ? Blocks.VOID_AIR.defaultBlockState() : states[at(x, y, z)]; }
        public LightChunk getChunkForLighting(int cx, int cz) { return cx < 0 || cz < 0 || cx >= COLUMNS || cz >= COLUMNS ? null : columns[cz * COLUMNS + cx]; }
        public BlockGetter getLevel() { return EmptyBlockGetter.INSTANCE; }

        int next(int below) {
            seed = seed * 6364136223846793005L + 1442695040888963407L;
            return (int) ((seed >>> 33) % below);
        }

        void put(int x, int y, int z, BlockState now) {
            BlockState was = state(x, y, z);
            states[at(x, y, z)] = now;
            if (!LightEngine.hasDifferentLightProperties(EmptyBlockGetter.INSTANCE, BlockPos.ZERO, was, now)) return;
            var column = columns[(z >> 4) * COLUMNS + (x >> 4)];
            column.sky.update(column, x & 15, y, z & 15);
            light.checkBlock(new BlockPos(x, y, z));
        }

        BlockState pick() {
            return switch (next(8)) {
                case 0, 1, 2 -> Blocks.AIR.defaultBlockState();
                case 3, 4 -> Blocks.STONE.defaultBlockState();
                case 5 -> Blocks.GLOWSTONE.defaultBlockState();
                default -> Block.stateById(next(Block.BLOCK_STATE_REGISTRY.size()));
            };
        }

        /** Every third round lays a floor; every round then changes blocks here and there. */
        long[] round(int n) {
            if (n % 3 == 0) {
                BlockState s = pick();
                int y = 10 + next(30), x0 = 14 + next(6), z0 = 14 + next(6);
                for (int z = 0; z < 14; z++) for (int x = 0; x < 14; x++) put(x0 + x, y, z0 + z, s);
            }
            for (int i = 0; i < 40; i++) {
                int x = 14 + next(20), y = 5 + next(36), z = 14 + next(20);
                put(x, y, z, pick());
            }
            light.runLightUpdates();
            long[] sums = { 0, 0 };
            for (int y = 0; y < HEIGHT; y++) for (int z = 0; z < COLUMNS * 16; z++) for (int x = 0; x < COLUMNS * 16; x++) {
                var p = new BlockPos(x, y, z);
                sums[0] = sums[0] * 1099511628211L + light.getLayerListener(LightLayer.BLOCK).getLightValue(p) + 1;
                sums[1] = sums[1] * 1099511628211L + light.getLayerListener(LightLayer.SKY).getLightValue(p) + 1;
            }
            return sums;
        }
    }

    static void answers(String path) throws Exception {
        var room = new Room();
        var rows = new StringBuilder();
        for (int n = 0; n < ROUNDS; n++) { long[] s = room.round(n); rows.append(String.format("    (0x%016xu64, 0x%016xu64),%n", s[0], s[1])); }
        try (var out = new PrintStream(path)) {
            out.print("""
                /// Generated by `tools/dump-light`: a sum over every cell's block light and one over its sky light, from Minecraft
                /// 1.21.1's own light engine, after each round of the changes `light_engine_tests.blood` makes.
                namespace voxel_client

                pub const LIGHT_ANSWERS: [(u64, u64); %d] = [
                %s]
                """.formatted(ROUNDS, rows));
        }
    }

    /** Which of a side's 16 by 16 cells a shape covers, row by row. */
    static List<Long> cells(VoxelShape shape, Direction side) {
        long[] rows = new long[4];
        for (var box : shape.toAabbs()) {
            double[] lo = { box.minX, box.minY, box.minZ }, hi = { box.maxX, box.maxY, box.maxZ };
            int a = side.getAxis() == Direction.Axis.X ? 1 : 0, b = side.getAxis() == Direction.Axis.Z ? 1 : 2;
            for (int v = 0; v < 16; v++) for (int u = 0; u < 16; u++) {
                if (lo[a] <= u / 16.0 + 1e-7 && hi[a] >= (u + 1) / 16.0 - 1e-7 && lo[b] <= v / 16.0 + 1e-7 && hi[b] >= (v + 1) / 16.0 - 1e-7) rows[v / 4] |= 1L << (v % 4 * 16 + u);
            }
        }
        return List.of(rows[0], rows[1], rows[2], rows[3]);
    }

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        var masks = new LinkedHashMap<List<Long>, Integer>();
        masks.put(List.of(0L, 0L, 0L, 0L), 0);
        var shapes = new HashMap<Integer, List<VoxelShape>>();
        var sets = new LinkedHashMap<List<Integer>, Integer>();
        sets.put(List.of(0, 0, 0, 0, 0, 0), 0);
        var runs = new StringBuilder();
        int last = -1, count = 0;
        for (BlockState s : Block.BLOCK_STATE_REGISTRY) {
            var set = new ArrayList<Integer>();
            for (Direction d : Direction.values()) {
                VoxelShape shape = LightEngine.getOcclusionShape(EmptyBlockGetter.INSTANCE, BlockPos.ZERO, s, d);
                int id = masks.computeIfAbsent(cells(shape, d), k -> masks.size());
                set.add(id);
                var like = shapes.computeIfAbsent(id * 3 + d.getAxis().ordinal(), k -> new ArrayList<>());
                if (like.size() < 4 && like.stream().noneMatch(o -> o == shape)) like.add(shape);
            }
            int value = sets.computeIfAbsent(set, k -> sets.size()) << 4 | s.getLightBlock(EmptyBlockGetter.INSTANCE, BlockPos.ZERO);
            if (value > 65535) throw new IllegalStateException("too many sets of sides");
            if (value == last) { count++; continue; }
            if (last >= 0) runs.append(count).append(' ').append(last).append(' ');
            last = value; count = 1;
        }
        runs.append(count).append(' ').append(last);

        // The covered cells must give vanilla's own answer for every two sides that can meet.
        var list = new ArrayList<>(masks.keySet());
        int asked = 0;
        for (var a : shapes.entrySet()) for (var b : shapes.entrySet()) {
            if (a.getKey() % 3 != b.getKey() % 3) continue;
            boolean full = true;
            for (int i = 0; i < 4; i++) full &= (list.get(a.getKey() / 3).get(i) | list.get(b.getKey() / 3).get(i)) == -1L;
            for (var x : a.getValue()) for (var y : b.getValue()) {
                asked++;
                if (Shapes.faceShapeOccludes(x, y) != full) throw new IllegalStateException("sides " + a.getKey() + " and " + b.getKey() + " do not fit the cells");
            }
        }
        System.err.println(masks.size() + " sides, " + sets.size() + " sets of six, " + asked + " meetings asked");

        var sides = new StringBuilder();
        for (var m : list) sides.append(String.format("    [0x%016xu64, 0x%016xu64, 0x%016xu64, 0x%016xu64],%n", m.get(0), m.get(1), m.get(2), m.get(3)));
        var six = new StringBuilder();
        for (var m : sets.keySet()) { six.append("    ["); for (int i = 0; i < 6; i++) six.append(i > 0 ? ", " : "").append(m.get(i)).append("u8"); six.append("],\n"); }
        try (var out = new PrintStream(args[0])) {
            out.print("""
                /// Generated by `tools/dump-light` from Minecraft 1.21.1: what each block state does to light passing through it.
                namespace voxel_client

                /// Runs of states, `count value`: the light a state takes away in the low four bits, and above them which six
                /// of `LIGHT_SIDE_SETS` its sides are.
                /// @derived net/minecraft/world/level/block/state/BlockBehaviour$BlockStateBase.getLightBlock & net/minecraft/world/level/lighting/LightEngine.getOcclusionShape
                pub const STATE_LIGHT_RUNS: str = "%s"

                /// Down, up, north, south, west and east, as places in `LIGHT_SIDES`.
                pub const LIGHT_SIDE_SETS: [[u8; 6]; %d] = [
                %s]

                /// The 16 by 16 cells a side covers, a bit each.
                pub const LIGHT_SIDES: [[u64; 4]; %d] = [
                %s]
                """.formatted(runs, sets.size(), six, masks.size(), sides));
        }
        answers(args[1]);
    }
}
