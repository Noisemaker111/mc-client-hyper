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
