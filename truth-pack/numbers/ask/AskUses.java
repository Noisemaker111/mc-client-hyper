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
    static final Set<String> broken = new HashSet<>();
    static final List<Object[]> clicks = new ArrayList<>();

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
        Vanilla.set(Stage.connection, net.minecraft.client.multiplayer.ClientPacketListener.class, "recipeManager", new net.minecraft.world.item.crafting.RecipeManager((net.minecraft.core.HolderLookup.Provider) Vanilla.get(Stage.connection, net.minecraft.client.multiplayer.ClientPacketListener.class, "registryAccess")));
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "mouseHandler", Vanilla.blank(net.minecraft.client.MouseHandler.class));
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "window", Vanilla.blank(com.mojang.blaze3d.platform.Window.class));
        stage.silentEvents = true;
        me = new LocalPlayer(mc, stage, Stage.connection, new StatsCounter(), new ClientRecipeBook(), false, false);
        me.input = new net.minecraft.client.player.Input();
        mode = Vanilla.blank(MultiPlayerGameMode.class);
        Vanilla.set(mode, MultiPlayerGameMode.class, "minecraft", mc);
        Vanilla.set(mode, MultiPlayerGameMode.class, "connection", Stage.connection);
        Vanilla.set(mode, MultiPlayerGameMode.class, "localPlayerMode", GameType.SURVIVAL);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "player", me);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "level", stage);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "gameMode", mode);
        hands();
        breaks();
        swings();
        durations();
        ends();
        mobs();
        strikes();
        for (Item item : BuiltInRegistries.ITEM) if (item instanceof net.minecraft.world.item.PlaceOnWaterBlockItem) {
            where = "an item in the air";
            attempt("item " + BuiltInRegistries.ITEM.getKey(item).getPath() + " use", new Scene().floor(of(Blocks.WATER)), item, null, Direction.UP);
        }
        for (Item item : BuiltInRegistries.ITEM) {
            if (!(item instanceof BlockItem b)) continue;
            looks = BuiltInRegistries.ITEM.getId(item);
            try { block(b); }
            catch (Throwable e) { failed.merge(e.toString(), 1, Integer::sum); }
        }
        failed.forEach((why, n) -> System.out.println(n + " times: " + why));
        // A thing vanilla could not be asked in one of its places is not asked at all.
        for (var one : clicks) {
            @SuppressWarnings("unchecked") var things = new LinkedHashSet<String>((Set<String>) one[0]);
            things.removeAll(broken);
            if (things.isEmpty()) continue;
            asked.write((byte[]) one[1]);
            said.writeUTF(String.join("+", things));
            said.write((byte[]) one[2]);
            cases++;
        }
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
        press(null, scene, item, at, face, sneaks);
    }

    /** One press of the use key with `item` in the main hand, on the block at `at` or, with none, into the air. */
    static void press(String thing, Scene scene, Item item, BlockPos at, Direction face, boolean sneaks) throws Exception {
        int n = looks++;
        float yaw = YAW[n % YAW.length], pitch = at == null ? 90 : PITCH[n / 3 % PITCH.length];
        double x = AT[n % 5], y = AT[n / 2 % 5], z = AT[n / 5 % 5];
        if (face.getAxis() == Direction.Axis.X) x = face == Direction.EAST ? 1 : 0;
        if (face.getAxis() == Direction.Axis.Y) y = face == Direction.UP ? 1 : 0;
        if (face.getAxis() == Direction.Axis.Z) z = face == Direction.SOUTH ? 1 : 0;
        lay(scene);
        me.getInventory().clearContent();
        me.getInventory().selected = 0;
        me.setItemInHand(InteractionHand.MAIN_HAND, new ItemStack(item, Math.min(5, item.getDefaultMaxStackSize())));
        me.getCooldowns().removeCooldown(item);
        me.stopUsingItem();
        // Over the middle of the ground, looking down, when nothing is clicked.
        me.setPos(MID.getX() + 0.5, MID.getY() + (at == null ? 0 : 20), MID.getZ() + 0.5);
        me.setYRot(yaw); me.setXRot(pitch); me.setYHeadRot(yaw);
        me.input.shiftKeyDown = sneaks;
        me.setShiftKeyDown(sneaks);
        var before = look();
        int[] held = holds();
        stage.random.setSeed(0);
        BlockPos p = at == null ? null : MID.offset(at);
        // As `Minecraft.startUseItem`: hand after hand, the block and the item on it first, then the item by itself.
        for (InteractionHand hand : InteractionHand.values()) {
            if (p != null) {
                var result = mode.useItemOn(me, hand, new BlockHitResult(new Vec3(p.getX() + (float) x, p.getY() + (float) y, p.getZ() + (float) z), face, p, false));
                if (result.consumesAction() || result == net.minecraft.world.InteractionResult.FAIL) break;
            }
            if (!me.getItemInHand(hand).isEmpty() && mode.useItem(me, hand).consumesAction()) break;
        }
        var changed = new ArrayList<Map.Entry<BlockPos, Integer>>();
        for (var e : look().entrySet()) if (!e.getValue().equals(before.get(e.getKey()))) changed.add(e);
        int[] after = holds();

        var things = new LinkedHashSet<String>();
        if (thing != null) things.add(thing);
        else {
            String name = BuiltInRegistries.ITEM.getKey(item).getPath();
            things.add("item " + name + " useOn");
            for (var e : changed) {
                Block came = Block.stateById(e.getValue()).getBlock();
                if (came.asItem() == item) things.add("block " + BuiltInRegistries.BLOCK.getKey(came).getPath() + " getStateForPlacement");
            }
        }
        var q = new ByteArrayOutputStream(); var a = new ByteArrayOutputStream();
        var ask = new DataOutputStream(q); var say = new DataOutputStream(a);
        ask.writeShort(BuiltInRegistries.ITEM.getId(item));
        ask.writeByte(Math.min(5, item.getDefaultMaxStackSize()));
        ask.writeByte(scene.stands.size());
        for (var e : scene.stands.entrySet()) { cell(ask, e.getKey()); ask.writeShort(Block.getId(e.getValue())); }
        ask.writeByte(at == null ? 0 : 1);
        cell(ask, at == null ? BlockPos.ZERO : at);
        ask.writeByte(face.get3DDataValue());
        // In hundredths, as is the look.
        for (double d : new double[] { x, y, z, yaw, pitch }) ask.writeInt((int) Math.round(d * 100));
        ask.writeByte(sneaks ? 1 : 0);
        String pressed = BuiltInRegistries.ITEM.getKey(item).getPath();
        say.writeUTF(where);
        say.writeUTF("press " + n + " with " + pressed + (at == null ? " into the air" : " on the " + face + " face of " + scene.stands.getOrDefault(at, of(Blocks.AIR)).toString().replace("Block{minecraft:", "").replace("}", "")) + (sneaks ? ", sneaking" : "") + ", yaw " + yaw + " pitch " + pitch);
        say.writeByte(changed.size());
        for (var e : changed) { cell(say, e.getKey()); say.writeShort(e.getValue()); say.writeUTF(Block.stateById(e.getValue()).toString().replace("Block{minecraft:", "").replace("}", "")); }
        var moved = new ArrayList<Integer>();
        for (int i = 0; i < after.length; i++) if (after[i] != held[i]) moved.add(i);
        say.writeByte(moved.size());
        for (int i : moved) { say.writeByte(i); say.writeShort(after[i] >> 8); say.writeByte(after[i] & 255); }
        clicks.add(new Object[] { things, q.toByteArray(), a.toByteArray() });
    }

    /** What is pressed on the blocks that answer an item in the hand. */
    static final String[] OFFERED = { "shears", "flint_and_steel", "fire_charge", "water_bucket", "lava_bucket", "powder_snow_bucket", "bucket", "glass_bottle", "potion", "bowl", "honeycomb", "ink_sac", "glow_ink_sac",
        "red_dye", "white_dye", "candle", "bone_meal", "iron_axe", "iron_shovel", "iron_hoe", "stick", "name_tag", "leather_boots", "compass", "music_disc_cat", "book", "glowstone", "apple", "flower_pot", "poppy", "oak_sapling", "cactus", "red_candle", "lead" };

    static boolean answers(Block b, String method, Class<?>... of) {
        for (Class<?> c = b.getClass(); c != Block.class && c != net.minecraft.world.level.block.state.BlockBehaviour.class; c = c.getSuperclass())
            for (var m : c.getDeclaredMethods()) if (m.getName().equals(method)) return true;
        return false;
    }

    /** A bare hand and an offered item on every block that answers one, in its states; every item pressed on grounds and into the air. */
    static void hands() throws Exception {
        Item[] offered = Arrays.stream(OFFERED).map(n -> BuiltInRegistries.ITEM.get(net.minecraft.resources.ResourceLocation.withDefaultNamespace(n))).toArray(Item[]::new);
        for (Block b : BuiltInRegistries.BLOCK) {
            String name = BuiltInRegistries.BLOCK.getKey(b).getPath();
            var states = b.getStateDefinition().getPossibleStates();
            int step = Math.max(1, states.size() / 24);
            boolean bare = answers(b, "useWithoutItem"), with = answers(b, "useItemOn");
            if (!bare && !with) continue;
            where = "a block clicked";
            for (int i = 0; i < states.size(); i += step) {
                Scene scene = new Scene().floor(of(Blocks.STONE)).put(0, 0, 0, states.get(i));
                for (Direction face : new Direction[] { Direction.UP, Direction.NORTH, Direction.from2DDataValue(i) }) {
                    if (bare) attempt("block " + name + " useWithoutItem", scene, Items.AIR, BlockPos.ZERO, face);
                }
                if (with) for (Item item : offered) attempt("block " + name + " useItemOn", scene, item, BlockPos.ZERO, Direction.from2DDataValue(i + looks));
            }
        }
        List<Block> grounds = List.of(Blocks.STONE, Blocks.GRASS_BLOCK, Blocks.DIRT, Blocks.OAK_LOG, Blocks.COPPER_BLOCK, Blocks.WAXED_COPPER_BLOCK, Blocks.EXPOSED_COPPER, Blocks.SAND, Blocks.ICE, Blocks.OBSIDIAN, Blocks.END_PORTAL_FRAME, Blocks.RAIL, Blocks.CAMPFIRE, Blocks.CANDLE, Blocks.TNT, Blocks.PUMPKIN, Blocks.DIRT_PATH, Blocks.WATER, Blocks.LAVA, Blocks.POWDER_SNOW, Blocks.WATER_CAULDRON, Blocks.BEEHIVE, Blocks.VINE);
        for (Item item : BuiltInRegistries.ITEM) {
            // A painting picks its picture from a tag the server sends; with none here it would never hang.
            if (item instanceof BlockItem || item == Items.AIR || item == Items.PAINTING) continue;
            String name = BuiltInRegistries.ITEM.getKey(item).getPath();
            where = "an item on a block";
            for (Block g : grounds) {
                Scene scene = new Scene().floor(of(Blocks.STONE)).put(0, 0, 0, of(g));
                attempt("item " + name + " useOn", scene, item, BlockPos.ZERO, Direction.UP);
                attempt("item " + name + " useOn", scene, item, BlockPos.ZERO, Direction.NORTH);
            }
            where = "an item in the air";
            for (Block g : List.of(Blocks.AIR, Blocks.WATER, Blocks.LAVA, Blocks.STONE)) attempt("item " + name + " use", new Scene().floor(of(g)), item, null, Direction.UP);
        }
    }

    /** Every block with something of its own to do when a player breaks it, broken: the block, its other half beside it. */
    static void breaks() throws Exception {
        for (Block b : BuiltInRegistries.BLOCK) {
            if (!answers(b, "playerWillDestroy")) continue;
            String thing = "block " + BuiltInRegistries.BLOCK.getKey(b).getPath() + " playerWillDestroy";
            var states = b.getStateDefinition().getPossibleStates();
            int step = Math.max(1, states.size() / 24);
            where = "a block broken";
            for (int i = 0; i < states.size(); i += step) {
                BlockState s = states.get(i);
                Scene scene = new Scene().floor(of(Blocks.STONE)).put(0, 0, 0, s);
                var half = net.minecraft.world.level.block.state.properties.BlockStateProperties.DOUBLE_BLOCK_HALF;
                if (s.hasProperty(half)) {
                    boolean low = s.getValue(half) == net.minecraft.world.level.block.state.properties.DoubleBlockHalf.LOWER;
                    scene.put(0, low ? 1 : -1, 0, s.setValue(half, low ? net.minecraft.world.level.block.state.properties.DoubleBlockHalf.UPPER : net.minecraft.world.level.block.state.properties.DoubleBlockHalf.LOWER));
                }
                if (b instanceof BedBlock) {
                    var part = s.getValue(BedBlock.PART);
                    boolean foot = part == net.minecraft.world.level.block.state.properties.BedPart.FOOT;
                    var to = BlockPos.ZERO.relative(foot ? s.getValue(BedBlock.FACING) : s.getValue(BedBlock.FACING).getOpposite());
                    scene.put(to.getX(), 0, to.getZ(), s.setValue(BedBlock.PART, foot ? net.minecraft.world.level.block.state.properties.BedPart.HEAD : net.minecraft.world.level.block.state.properties.BedPart.FOOT));
                }
                try { broken(thing, scene); }
                catch (Throwable e) { AskUses.broken.add(thing); failed.merge(thing + ": " + e, 1, Integer::sum); }
            }
        }
    }

    /** A stone broken in creative with every item that has a say in whether it breaks. */
    @SuppressWarnings("unchecked")
    static void swings() throws Exception {
        var profile = new com.mojang.authlib.GameProfile(new UUID(0, 0), "Steve");
        var infos = (Map<UUID, net.minecraft.client.multiplayer.PlayerInfo>) Vanilla.get(Stage.connection, net.minecraft.client.multiplayer.ClientPacketListener.class, "playerInfoMap");
        var info = new net.minecraft.client.multiplayer.PlayerInfo(profile, false);
        Vanilla.set(info, net.minecraft.client.multiplayer.PlayerInfo.class, "gameMode", GameType.CREATIVE);
        infos.put(me.getUUID(), info);
        for (Item item : BuiltInRegistries.ITEM) {
            if (!overrides(item, "canAttackBlock")) continue;
            where = "swung in creative";
            broken("item " + BuiltInRegistries.ITEM.getKey(item).getPath() + " canAttackBlock", new Scene().floor(of(Blocks.STONE)).put(0, 0, 0, of(Blocks.STONE)), item);
        }
        infos.clear();
        Vanilla.set(me, net.minecraft.client.player.AbstractClientPlayer.class, "playerInfo", null);
    }

    /** How long a use of each item with its own say lasts, as its plain stack tells it. */
    static void durations() throws Exception {
        for (Item item : BuiltInRegistries.ITEM) {
            // A goat horn lasts as long as the instrument the server gives it, which a plain stack has none of.
            if (!overrides(item, "getUseDuration") || item == Items.GOAT_HORN) continue;
            var q = new ByteArrayOutputStream(); var a = new ByteArrayOutputStream();
            var ask = new DataOutputStream(q); var say = new DataOutputStream(a);
            ask.writeShort(BuiltInRegistries.ITEM.getId(item));
            ask.writeByte(1); ask.writeByte(0); ask.writeByte(4);
            cell(ask, BlockPos.ZERO);
            ask.writeByte(1);
            for (int i = 0; i < 5; i++) ask.writeInt(0);
            ask.writeByte(0);
            int ticks = new ItemStack(item).getUseDuration(me);
            say.writeUTF("its use time");
            say.writeUTF("how many ticks a use of " + BuiltInRegistries.ITEM.getKey(item).getPath() + " lasts");
            say.writeByte(0);
            // Told as a slot past the last: the ticks in its item and count.
            say.writeByte(1); say.writeByte(255); say.writeShort(ticks >> 8); say.writeByte(ticks & 255);
            clicks.add(new Object[] { new LinkedHashSet<>(List.of("item " + BuiltInRegistries.ITEM.getKey(item).getPath() + " getUseDuration")), q.toByteArray(), a.toByteArray() });
        }
    }

    /** A use held to its end, and one let go of before it: what the hand then holds. */
    static void ends() throws Exception {
        for (Item item : BuiltInRegistries.ITEM) {
            String name = BuiltInRegistries.ITEM.getKey(item).getPath();
            if (overrides(item, "finishUsingItem")) {
                for (int count : new int[] { 1, Math.min(3, item.getDefaultMaxStackSize()) }) held("item " + name + " finishUsingItem", "a use held to its end", name, item, count, 5, () -> {
                    ItemStack stack = me.getMainHandItem();
                    ItemStack left = stack.finishUsingItem(stage, me);
                    if (left != stack) me.setItemInHand(InteractionHand.MAIN_HAND, left);
                });
            }
            if (overrides(item, "releaseUsing")) held("item " + name + " releaseUsing", "a use let go", name, item, 1, 6, () -> {
                me.getInventory().setItem(9, new ItemStack(Items.ARROW, 5));
                mode.useItem(me, InteractionHand.MAIN_HAND);
                me.getMainHandItem().releaseUsing(stage, me, me.getMainHandItem().getUseDuration(me) - 30);
                me.stopUsingItem();
            });
        }
    }

    interface Doing { void now() throws Exception; }

    /** `count` of an item in the hand over open ground, something done with it, and what the slots then hold. */
    static void held(String thing, String where, String name, Item item, int count, int how, Doing doing) {
        try {
            lay(new Scene().floor(of(Blocks.STONE)));
            me.getInventory().clearContent();
            me.getInventory().selected = 0;
            me.setItemInHand(InteractionHand.MAIN_HAND, new ItemStack(item, count));
            me.getCooldowns().removeCooldown(item);
            me.stopUsingItem();
            me.setPos(MID.getX() + 0.5, MID.getY(), MID.getZ() + 0.5);
            stage.random.setSeed(0);
            // What is lent for the doing is there before it, and so is not a change.
            if (how == 6) me.getInventory().setItem(9, new ItemStack(Items.ARROW, 5));
            int[] before = holds();
            doing.now();
            int[] after = holds();
            var q = new ByteArrayOutputStream(); var a = new ByteArrayOutputStream();
            var ask = new DataOutputStream(q); var say = new DataOutputStream(a);
            ask.writeShort(BuiltInRegistries.ITEM.getId(item));
            ask.writeByte(count); ask.writeByte(1);
            cell(ask, new BlockPos(0, -1, 0)); ask.writeShort(Block.getId(of(Blocks.STONE)));
            ask.writeByte(how);
            cell(ask, BlockPos.ZERO);
            ask.writeByte(1);
            for (int i = 0; i < 5; i++) ask.writeInt(0);
            ask.writeByte(0);
            say.writeUTF(where);
            say.writeUTF(count + " of " + name + ", " + where);
            say.writeByte(0);
            var moved = new ArrayList<Integer>();
            for (int i = 0; i < after.length; i++) if (after[i] != before[i]) moved.add(i);
            say.writeByte(moved.size());
            for (int i : moved) { say.writeByte(i); say.writeShort(after[i] >> 8); say.writeByte(after[i] & 255); }
            clicks.add(new Object[] { new LinkedHashSet<>(List.of(thing)), q.toByteArray(), a.toByteArray() });
        } catch (Throwable e) { broken.add(thing); failed.merge(thing + ": " + e, 1, Integer::sum); }
    }

    /** Every item with something to say to a living thing, offered to a sheep and to a pig. */
    static void mobs() throws Exception {
        var kinds = List.of(net.minecraft.world.entity.EntityType.SHEEP, net.minecraft.world.entity.EntityType.PIG);
        for (Item item : BuiltInRegistries.ITEM) {
            if (!overrides(item, "interactLivingEntity")) continue;
            String name = BuiltInRegistries.ITEM.getKey(item).getPath();
            for (var kind : kinds) held("item " + name + " interactLivingEntity", "offered to a " + BuiltInRegistries.ENTITY_TYPE.getKey(kind).getPath(), name, item, Math.min(3, item.getDefaultMaxStackSize()), kind == net.minecraft.world.entity.EntityType.SHEEP ? 7 : 8, () -> {
                var mob = (net.minecraft.world.entity.LivingEntity) kind.create(stage);
                mob.setPos(MID.getX() + 1.5, MID.getY(), MID.getZ() + 0.5);
                if (!mode.interact(me, mob, InteractionHand.MAIN_HAND).consumesAction()) mode.useItem(me, InteractionHand.MAIN_HAND);
            });
        }
    }

    /** The first swing at every block that answers one. */
    static void strikes() throws Exception {
        for (Block b : BuiltInRegistries.BLOCK) {
            if (!answers(b, "attack")) continue;
            String thing = "block " + BuiltInRegistries.BLOCK.getKey(b).getPath() + " attack";
            for (BlockState s : b.getStateDefinition().getPossibleStates()) {
                try { broken(thing, new Scene().floor(of(Blocks.STONE)).put(0, 0, 0, s), Items.AIR, 9); }
                catch (Throwable e) { broken.add(thing); failed.merge(thing + ": " + e, 1, Integer::sum); }
            }
        }
    }

    static boolean overrides(Item item, String method) {
        for (Class<?> c = item.getClass(); c != Item.class; c = c.getSuperclass())
            for (var m : c.getDeclaredMethods()) if (m.getName().equals(method)) return true;
        return false;
    }

    /** The block in the middle broken, as a finished dig leaves it on the client. */
    static void broken(String thing, Scene scene) throws Exception { broken(thing, scene, Items.AIR); }

    static void broken(String thing, Scene scene, Item with) throws Exception { broken(thing, scene, with, with == Items.AIR ? 2 : 3); }

    /** As `how` says: nine is a first swing, which breaks nothing. */
    static void broken(String thing, Scene scene, Item with, int how) throws Exception {
        int n = looks++;
        lay(scene);
        me.getInventory().clearContent();
        me.getInventory().selected = 0;
        me.setItemInHand(InteractionHand.MAIN_HAND, new ItemStack(with));
        me.setPos(MID.getX() + 0.5, MID.getY() + 20, MID.getZ() + 0.5);
        var before = look();
        stage.random.setSeed(0);
        if (how == 9) scene.stands.get(BlockPos.ZERO).attack(stage, MID, me);
        else mode.destroyBlock(MID);
        var changed = new ArrayList<Map.Entry<BlockPos, Integer>>();
        for (var e : look().entrySet()) if (!e.getValue().equals(before.get(e.getKey()))) changed.add(e);
        var q = new ByteArrayOutputStream(); var a = new ByteArrayOutputStream();
        var ask = new DataOutputStream(q); var say = new DataOutputStream(a);
        ask.writeShort(BuiltInRegistries.ITEM.getId(with));
        ask.writeByte(with == Items.AIR ? 0 : 1);
        ask.writeByte(scene.stands.size());
        for (var e : scene.stands.entrySet()) { cell(ask, e.getKey()); ask.writeShort(Block.getId(e.getValue())); }
        // Two: broken, three: broken in creative, where one is a click on a block and nought a use into the air.
        ask.writeByte(how);
        cell(ask, BlockPos.ZERO);
        ask.writeByte(1);
        for (int i = 0; i < 5; i++) ask.writeInt(0);
        ask.writeByte(0);
        say.writeUTF(where);
        say.writeUTF("press " + n + (how == 9 ? ": swing at " : ": break ") + scene.stands.get(BlockPos.ZERO).toString().replace("Block{minecraft:", "").replace("}", ""));
        say.writeByte(changed.size());
        for (var e : changed) { cell(say, e.getKey()); say.writeShort(e.getValue()); say.writeUTF(Block.stateById(e.getValue()).toString().replace("Block{minecraft:", "").replace("}", "")); }
        say.writeByte(0);
        clicks.add(new Object[] { new LinkedHashSet<>(List.of(thing)), q.toByteArray(), a.toByteArray() });
    }

    static void attempt(String thing, Scene scene, Item item, BlockPos at, Direction face) {
        try { press(thing, scene, item, at, face, false); }
        catch (Throwable e) { broken.add(thing); failed.merge(thing + ": " + e, 1, Integer::sum); }
    }

    /** Every slot the client holds: the item and how many. */
    static int[] holds() {
        var inventory = me.getInventory();
        int[] all = new int[inventory.getContainerSize()];
        for (int i = 0; i < all.length; i++) { var stack = inventory.getItem(i); all[i] = stack.isEmpty() ? 0 : BuiltInRegistries.ITEM.getId(stack.getItem()) << 8 | stack.getCount(); }
        return all;
    }

    static void cell(DataOutputStream to, BlockPos p) throws IOException { to.writeByte(p.getX()); to.writeByte(p.getY()); to.writeByte(p.getZ()); }
}
