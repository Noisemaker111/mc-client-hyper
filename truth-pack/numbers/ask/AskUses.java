import java.io.*;
import java.nio.file.*;
import java.util.*;
import java.util.zip.GZIPOutputStream;
import net.minecraft.client.ClientRecipeBook;
import net.minecraft.client.multiplayer.ClientChunkCache;
import net.minecraft.client.multiplayer.MultiPlayerGameMode;
import net.minecraft.client.player.LocalPlayer;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.network.Connection;
import net.minecraft.network.protocol.PacketFlow;
import net.minecraft.stats.StatsCounter;
import net.minecraft.world.InteractionHand;
import net.minecraft.world.item.*;
import net.minecraft.world.level.GameType;
import net.minecraft.world.level.block.*;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.phys.*;

/** What the client does by itself when a block is put down, before the server says anything: every item that puts one
 *  down, against every face, looking every way, on several grounds, into what gives way and onto more of itself. The
 *  click goes to `MultiPlayerGameMode.useItemOn`, and the answer is every block the client's own world then holds
 *  differently. */
public class AskUses {
    static final float[] YAW = { 3f, 93f, 181f, 268f, 25f, 47f, 70f, 115f, 137f, 160f, 204f, 226f, 249f, 293f, 317f, 340f }, PITCH = { 2f, 63f, -61f, 30f, -28f, 86f, -85f };
    static final double[] AT = { 0.5, 0.2, 0.8, 0.45, 0.6 };
    static final BlockPos MID = new BlockPos(8, 64, 8);
    static final int REACH = 3;
    static Stage stage;
    static LocalPlayer me;
    static MultiPlayerGameMode mode;
    static int looks, cases;
    /** Which kind of place the clicks now asked are in. */
    static String where;
    static final ByteArrayOutputStream askedBytes = new ByteArrayOutputStream(), saidBytes = new ByteArrayOutputStream();
    static final DataOutputStream asked = new DataOutputStream(askedBytes), said = new DataOutputStream(saidBytes);
    static final TreeMap<String, Integer> failed = new TreeMap<>();

    public static void main(String[] args) throws Exception {
        Vanilla.start();
        stage = Stage.start();
        stage.real = true;
        // A column open to the sky by day, as the client finds one with nothing over it.
        Stage.open = 15;
        Stage.torch = 0;
        stage.broken = new ArrayList<>();
        var mc = Vanilla.minecraft;
        Vanilla.set(Stage.connection, net.minecraft.client.multiplayer.ClientCommonPacketListenerImpl.class, "connection", new Connection(PacketFlow.CLIENTBOUND));
        Vanilla.set(Stage.connection, net.minecraft.client.multiplayer.ClientPacketListener.class, "localGameProfile", new com.mojang.authlib.GameProfile(new UUID(0, 0), "Steve"));
        me = new LocalPlayer(mc, stage, Stage.connection, new StatsCounter(), new ClientRecipeBook(), false, false);
        me.input = new net.minecraft.client.player.Input();
        mode = Vanilla.blank(MultiPlayerGameMode.class);
        Vanilla.set(mode, MultiPlayerGameMode.class, "minecraft", mc);
        Vanilla.set(mode, MultiPlayerGameMode.class, "connection", Stage.connection);
        Vanilla.set(mode, MultiPlayerGameMode.class, "localPlayerMode", GameType.SURVIVAL);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "player", me);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "level", stage);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "gameMode", mode);
        for (Item item : BuiltInRegistries.ITEM) {
            if (!(item instanceof BlockItem b)) continue;
            looks = BuiltInRegistries.ITEM.getId(item);
            try { block(b); }
            catch (Throwable e) { failed.merge(e.toString(), 1, Integer::sum); }
        }
        failed.forEach((why, n) -> System.out.println(n + " items: " + why));
        String out = args[0];
        write(out + "/uses.asked.gz", askedBytes);
        write(out + "/uses.said.gz", saidBytes);
        System.out.println(cases + " clicks");
        Runtime.getRuntime().halt(0);
    }

    static void write(String to, ByteArrayOutputStream body) throws IOException {
        try (var file = new DataOutputStream(new GZIPOutputStream(Files.newOutputStream(Path.of(to))))) { file.writeInt(cases); body.writeTo(file); }
    }

    static BlockState of(Block b) { return b.defaultBlockState(); }

    /** What stands about a click, by its place from the middle. */
    static final class Scene {
        final LinkedHashMap<BlockPos, BlockState> stands = new LinkedHashMap<>();
        Scene put(int x, int y, int z, BlockState s) { stands.put(new BlockPos(x, y, z), s); return this; }
        Scene floor(BlockState s) { for (int x = -1; x <= 1; x++) for (int z = -1; z <= 1; z++) put(x, -1, z, s); return this; }
    }

    static void block(BlockItem item) throws Exception {
        Block b = item.getBlock();
        BlockState stone = of(Blocks.STONE);
        where = "on stone";
        Scene cube = new Scene().put(0, 0, 0, stone);
        for (int n = 0; n < 12; n++) click(cube, item, BlockPos.ZERO, Direction.values()[n % 6], n % 8 == 7);
        if (b instanceof CocoaBlock) { Scene trunk = new Scene().put(0, 0, 0, of(Blocks.JUNGLE_LOG)); for (int n = 0; n < 4; n++) click(trunk, item, BlockPos.ZERO, Direction.from2DDataValue(n), false); }
        where = "on the ground";
        for (Block g : List.of(Blocks.GRASS_BLOCK, Blocks.SAND, Blocks.FARMLAND, Blocks.SOUL_SAND, Blocks.NETHERRACK, Blocks.MYCELIUM, Blocks.OAK_LEAVES, Blocks.GLASS, Blocks.OAK_FENCE, Blocks.ICE, Blocks.MOSS_BLOCK, Blocks.CRIMSON_NYLIUM))
            click(new Scene().floor(of(g)), item, new BlockPos(0, -1, 0), Direction.UP, false);
        click(new Scene().floor(of(Blocks.SAND)).put(1, -1, 0, of(Blocks.WATER)), item, new BlockPos(0, -1, 0), Direction.UP, false);
        where = "into what gives way";
        for (BlockState in : List.of(of(Blocks.SHORT_GRASS), of(Blocks.SNOW), of(Blocks.WATER), of(Blocks.LAVA), of(Blocks.FIRE))) {
            Scene at = new Scene().floor(of(Blocks.GRASS_BLOCK)).put(0, 0, 0, in);
            click(at, item, BlockPos.ZERO, Direction.UP, false);
            click(at, item, BlockPos.ZERO, Direction.NORTH, false);
        }
        // Onto and beside more of itself.
        where = "onto its own";
        Scene more = new Scene().floor(of(Blocks.GRASS_BLOCK)).put(0, 0, 0, of(b));
        for (Direction face : Direction.values()) click(more, item, BlockPos.ZERO, face, false);
        // Among neighbours it may join.
        where = "among neighbours";
        Scene among = new Scene().floor(stone).put(0, 0, -1, of(Blocks.OAK_FENCE)).put(0, 0, 1, stone).put(-1, 0, 0, of(Blocks.GLASS_PANE)).put(1, 0, 0, of(b));
        for (int n = 0; n < 4; n++) click(among, item, new BlockPos(0, -1, 0), Direction.UP, false);
        where = "under a block";
        Scene under = new Scene().floor(stone).put(0, 1, 0, stone).put(0, 0, 1, of(Blocks.REDSTONE_BLOCK)).put(1, 0, 0, stone);
        for (int n = 0; n < 4; n++) click(under, item, new BlockPos(0, -1, 0), Direction.UP, false);
    }

    /** A new piece of world, nine chunks of air, holding the scene. */
    @SuppressWarnings("unchecked")
    static void lay(Scene scene) throws Exception {
        var store = Vanilla.get(stage.getChunkSource(), ClientChunkCache.class, "storage");
        var held = (java.util.concurrent.atomic.AtomicReferenceArray<net.minecraft.world.level.chunk.LevelChunk>) Vanilla.get(store, store.getClass(), "chunks");
        for (int cz = -1; cz < 2; cz++) for (int cx = -1; cx < 2; cx++) held.set((Integer) Vanilla.call(store.getClass(), store, "getIndex", cx, cz), new net.minecraft.world.level.chunk.LevelChunk(stage, new net.minecraft.world.level.ChunkPos(cx, cz)));
        // As the server's own chunk says it: nothing beside a block has a say in it.
        for (var e : scene.stands.entrySet()) stage.setBlock(MID.offset(e.getKey()), e.getValue(), 2 | 16);
    }

    static Map<BlockPos, Integer> look() {
        var seen = new LinkedHashMap<BlockPos, Integer>();
        for (int y = -REACH; y <= REACH; y++) for (int z = -REACH; z <= REACH; z++) for (int x = -REACH; x <= REACH; x++)
            seen.put(new BlockPos(x, y, z), Block.getId(stage.getBlockState(MID.offset(x, y, z))));
        return seen;
    }

    static void click(Scene scene, BlockItem item, BlockPos at, Direction face, boolean sneaks) throws Exception {
        int n = looks++;
        float yaw = YAW[n % YAW.length], pitch = PITCH[n / 3 % PITCH.length];
        double x = AT[n % 5], y = AT[n / 2 % 5], z = AT[n / 5 % 5];
        if (face.getAxis() == Direction.Axis.X) x = face == Direction.EAST ? 1 : 0;
        if (face.getAxis() == Direction.Axis.Y) y = face == Direction.UP ? 1 : 0;
        if (face.getAxis() == Direction.Axis.Z) z = face == Direction.SOUTH ? 1 : 0;
        lay(scene);
        me.getInventory().clearContent();
        me.getInventory().selected = 0;
        me.setItemInHand(InteractionHand.MAIN_HAND, new ItemStack(item, Math.min(5, item.getDefaultMaxStackSize())));
        me.getCooldowns().removeCooldown(item);
        me.setPos(MID.getX() + 0.5, MID.getY() + 20, MID.getZ() + 0.5);
        me.setYRot(yaw); me.setXRot(pitch); me.setYHeadRot(yaw);
        me.input.shiftKeyDown = sneaks;
        me.setShiftKeyDown(sneaks);
        var before = look();
        BlockPos p = MID.offset(at);
        stage.random.setSeed(0);
        mode.useItemOn(me, InteractionHand.MAIN_HAND, new BlockHitResult(new Vec3(p.getX() + (float) x, p.getY() + (float) y, p.getZ() + (float) z), face, p, false));
        var changed = new ArrayList<Map.Entry<BlockPos, Integer>>();
        for (var e : look().entrySet()) if (!e.getValue().equals(before.get(e.getKey()))) changed.add(e);

        String name = BuiltInRegistries.ITEM.getKey(item).getPath();
        var things = new LinkedHashSet<String>(List.of("item " + name + " useOn"));
        for (var e : changed) {
            Block came = Block.stateById(e.getValue()).getBlock();
            if (came.asItem() == item) things.add("block " + BuiltInRegistries.BLOCK.getKey(came).getPath() + " getStateForPlacement");
        }
        asked.writeShort(BuiltInRegistries.ITEM.getId(item));
        asked.writeByte(scene.stands.size());
        for (var e : scene.stands.entrySet()) { cell(asked, e.getKey()); asked.writeShort(Block.getId(e.getValue())); }
        cell(asked, at);
        asked.writeByte(face.get3DDataValue());
        // In hundredths, as is the look.
        for (double d : new double[] { x, y, z, yaw, pitch }) asked.writeInt((int) Math.round(d * 100));
        asked.writeByte(sneaks ? 1 : 0);
        said.writeUTF(String.join("+", things));
        said.writeUTF(where);
        said.writeUTF("click " + n + " on the " + face + " face of " + BuiltInRegistries.BLOCK.getKey(stage.getBlockState(p).getBlock()).getPath() + (sneaks ? ", sneaking" : "") + ", yaw " + yaw + " pitch " + pitch);
        said.writeByte(changed.size());
        for (var e : changed) { cell(said, e.getKey()); said.writeShort(e.getValue()); said.writeUTF(Block.stateById(e.getValue()).toString().replace("Block{minecraft:", "").replace("}", "")); }
        cases++;
    }

    static void cell(DataOutputStream to, BlockPos p) throws IOException { to.writeByte(p.getX()); to.writeByte(p.getY()); to.writeByte(p.getZ()); }
}
