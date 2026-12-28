import java.io.*;
import java.util.*;
import net.minecraft.client.*;
import net.minecraft.client.player.*;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.stats.StatsCounter;
import net.minecraft.util.RandomSource;
import net.minecraft.world.effect.*;
import net.minecraft.world.entity.*;
import net.minecraft.world.entity.ai.attributes.*;
import net.minecraft.world.entity.animal.Pig;
import net.minecraft.world.entity.animal.camel.Camel;
import net.minecraft.world.entity.animal.horse.AbstractHorse;
import net.minecraft.world.entity.monster.Strider;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.entity.vehicle.*;
import net.minecraft.world.item.*;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.*;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.block.piston.PistonMovingBlockEntity;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.entity.EntityTypeTest;
import net.minecraft.world.phys.*;
import java.util.function.Predicate;

/** What vanilla's own player does on what it rides, and what stands in its way or pushes it: the same made-up places as `DumpMovement`, whose level and player these are. */
public class DumpRiding {
    static final int WALKS = 0, BOAT = 1, RAFT = 2, CHEST_BOAT = 3, CHEST_RAFT = 4, CART = 5, HORSE = 6, DONKEY = 7, MULE = 8, SKELETON_HORSE = 9, ZOMBIE_HORSE = 10, CAMEL = 11, PIG = 12, STRIDER = 13, KINDS = 14;
    static final int HOT = 1, RAINS = 2, BOOSTS = 4, SADDLED = 8, SITS = 16, REARS = 32, AFTER = 64, BEFORE = 128, PUSHED = 256;
    static final int KNOCKED = 1, MOVED = 2;
    static List<net.minecraft.core.Holder<MobEffect>> effects() { return List.of(MobEffects.JUMP, MobEffects.LEVITATION, MobEffects.SLOW_FALLING, MobEffects.DOLPHINS_GRACE); }

    /** The other things in the level: what stands beside the player, and what it rides. */
    static final List<Entity> about = new ArrayList<>();
    static final class Yard extends DumpMovement.Yard {
        Yard(net.minecraft.client.multiplayer.ClientPacketListener c, net.minecraft.client.multiplayer.ClientLevel.ClientLevelData d, net.minecraft.core.Holder<net.minecraft.world.level.dimension.DimensionType> dimension) { super(c, d, dimension); }
        @Override public List<Entity> getEntities(Entity but, AABB in, Predicate<? super Entity> which) {
            var out = new ArrayList<Entity>();
            if (but == null) { // a piston asks: the server has the last word on everyone but the player and what it steers
                for (Entity e : about) if ((e instanceof LocalPlayer || e.isControlledByLocalInstance()) && e.getBoundingBox().intersects(in) && which.test(e)) out.add(e);
                return out;
            }
            for (Entity e : about) if (e != but && e.getBoundingBox().intersects(in) && which.test(e)) out.add(e);
            return out;
        }
        @Override public BlockEntity getBlockEntity(net.minecraft.core.BlockPos p) { return moving.get(p); }
        @Override public <T extends Entity> List<T> getEntities(EntityTypeTest<Entity, T> kind, AABB in, Predicate<? super T> which) {
            var out = new ArrayList<T>();
            for (Entity e : about) { T t = kind.tryCast(e); if (t != null && t.getBoundingBox().intersects(in) && which.test(t)) out.add(t); }
            return out;
        }
    }

    /** The blocks on their way, in the order they tick. */
    static final Map<net.minecraft.core.BlockPos, PistonMovingBlockEntity> moving = new LinkedHashMap<>();
    static final List<BlockState> goes = new ArrayList<>();
    /** Pistons beside the player fire: what they were moving is gone, and up to four blocks set off. */
    static void fire(DataOutputStream o, Random r, LocalPlayer me) throws IOException {
        var yard = DumpMovement.yard;
        for (var p : moving.keySet()) put(yard, p, Blocks.AIR.defaultBlockState());
        moving.clear();
        if (goes.isEmpty()) for (BlockState s : Block.BLOCK_STATE_REGISTRY)
            if ((s.getPistonPushReaction() == net.minecraft.world.level.material.PushReaction.NORMAL || s.getPistonPushReaction() == net.minecraft.world.level.material.PushReaction.PUSH_ONLY) && !s.isAir() && !s.hasBlockEntity() && s.getFluidState().isEmpty() && !s.is(Blocks.PISTON) && !s.is(Blocks.STICKY_PISTON)) goes.add(s);
        int n = 1 + r.nextInt(4);
        for (int i = 0; i < n; i++) {
            var p = new net.minecraft.core.BlockPos(net.minecraft.util.Mth.floor(me.getX()) + r.nextInt(3) - 1, net.minecraft.util.Mth.floor(me.getY()) + r.nextInt(4) - 1, net.minecraft.util.Mth.floor(me.getZ()) + r.nextInt(3) - 1);
            boolean in = p.getX() >= yard.x0 && p.getY() >= yard.y0 && p.getZ() >= yard.z0 && p.getX() < yard.x0 + yard.nx && p.getY() < yard.y0 + yard.ny && p.getZ() < yard.z0 + yard.nz;
            var way = net.minecraft.core.Direction.from3DDataValue(r.nextInt(6));
            boolean out = r.nextBoolean(), source = r.nextInt(3) == 0, sticky = r.nextBoolean();
            BlockState s = switch (r.nextInt(3)) { case 0 -> Blocks.SLIME_BLOCK.defaultBlockState(); case 1 -> Blocks.HONEY_BLOCK.defaultBlockState(); default -> goes.get(r.nextInt(goes.size())); };
            if (source) s = out ? Blocks.PISTON_HEAD.defaultBlockState().setValue(net.minecraft.world.level.block.piston.PistonHeadBlock.FACING, way).setValue(net.minecraft.world.level.block.piston.PistonHeadBlock.TYPE, sticky ? net.minecraft.world.level.block.state.properties.PistonType.STICKY : net.minecraft.world.level.block.state.properties.PistonType.DEFAULT)
                : (sticky ? Blocks.STICKY_PISTON : Blocks.PISTON).defaultBlockState().setValue(net.minecraft.world.level.block.piston.PistonBaseBlock.FACING, way);
            boolean sets = in && !moving.containsKey(p);
            o.writeByte(sets ? 1 : 2);
            if (!sets) continue;
            o.writeInt(p.getX()); o.writeInt(p.getY()); o.writeInt(p.getZ()); o.writeShort(Block.getId(s)); o.writeByte(way.get3DDataValue()); o.writeByte((out ? 1 : 0) | (source ? 2 : 0));
            var is = Blocks.MOVING_PISTON.defaultBlockState();
            var e = new PistonMovingBlockEntity(p, is, s, way, out, source);
            e.setLevel(yard);
            put(yard, p, is); moving.put(p, e);
        }
        o.writeByte(0);
    }
    static void put(DumpMovement.Yard yard, net.minecraft.core.BlockPos p, BlockState s) { yard.blocks[((p.getY() - yard.y0) * yard.nz + p.getZ() - yard.z0) * yard.nx + p.getX() - yard.x0] = s; }

    static Entity steed(int kind) {
        return switch (kind) {
            case BOAT -> new Boat(DumpMovement.yard, 0, 0, 0);
            case RAFT -> { var b = new Boat(DumpMovement.yard, 0, 0, 0); b.setVariant(Boat.Type.BAMBOO); yield b; }
            case CHEST_BOAT -> new ChestBoat(DumpMovement.yard, 0, 0, 0);
            case CHEST_RAFT -> { var b = new ChestBoat(DumpMovement.yard, 0, 0, 0); b.setVariant(Boat.Type.BAMBOO); yield b; }
            case CART -> new Minecart(DumpMovement.yard, 0, 0, 0);
            case HORSE -> EntityType.HORSE.create(DumpMovement.yard);
            case DONKEY -> EntityType.DONKEY.create(DumpMovement.yard);
            case MULE -> EntityType.MULE.create(DumpMovement.yard);
            case SKELETON_HORSE -> EntityType.SKELETON_HORSE.create(DumpMovement.yard);
            case ZOMBIE_HORSE -> EntityType.ZOMBIE_HORSE.create(DumpMovement.yard);
            case CAMEL -> EntityType.CAMEL.create(DumpMovement.yard);
            case PIG -> EntityType.PIG.create(DumpMovement.yard);
            case STRIDER -> EntityType.STRIDER.create(DumpMovement.yard);
            default -> null;
        };
    }
    /** Someone else aboard who does nothing there: a cart, which no fall hurts and nothing steers. */
    static void seat(Entity on) { var cart = new Minecart(DumpMovement.yard, 0, 0, 0); cart.setId(9); if (!cart.startRiding(on, true)) throw new IllegalStateException("no seat"); }
    static void flag(AbstractHorse h, int flag) { DumpMovement.Vanilla.call(AbstractHorse.class, h, "setFlag", flag, true); }

    static void ask(DataOutputStream o, Random r, int kind, List<BlockState> palette, int ticks, boolean whole) throws Exception {
        var mc = Minecraft.getInstance();
        var yard = DumpMovement.yard;
        long from = r.nextLong();
        int nx = 9, ny = 9, nz = 9;
        boolean far = r.nextInt(4) == 0;
        int x0 = far ? r.nextInt(40_000_000) - 20_000_000 : r.nextInt(64) - 32, y0 = r.nextInt(120) - 20, z0 = far ? r.nextInt(40_000_000) - 20_000_000 : r.nextInt(64) - 32;
        int[] full = new int[ny];
        int busy = r.nextInt(4);
        for (int y = 0; y < ny; y++) full[y] = y == 0 ? 97 : y < 3 ? 10 + r.nextInt(60) : busy == 0 ? r.nextInt(50) : r.nextInt(8);
        if (r.nextInt(3) == 0) full[1] = full[2] = 97; // a floor, or a pool
        o.writeLong(from); o.writeByte(nx); o.writeByte(ny); o.writeByte(nz); for (int v : full) o.writeByte(v);
        o.writeByte(palette.size()); for (BlockState s : palette) o.writeShort(Block.getId(s));
        o.writeInt(x0); o.writeInt(y0); o.writeInt(z0);
        DumpMovement.seed = from;
        yard.x0 = x0; yard.y0 = y0; yard.z0 = z0; yard.nx = nx; yard.ny = ny; yard.nz = nz;
        yard.blocks = new BlockState[nx * ny * nz];
        for (int i = 0, y = 0; y < ny; y++) for (int z = 0; z < nz; z++) for (int x = 0; x < nx; x++, i++)
            yard.blocks[i] = DumpMovement.below(100) < full[y] ? palette.get(DumpMovement.below(palette.size())) : Blocks.AIR.defaultBlockState();

        int f = 0;
        for (int b : new int[] { HOT, RAINS, SITS }) if (r.nextInt(8) == 0) f |= b;
        if (r.nextBoolean()) f |= BOOSTS;
        if (r.nextInt(10) > 0) f |= SADDLED;
        if (r.nextInt(6) == 0) f |= REARS;
        if (kind == BOAT || kind == RAFT || kind == CAMEL) f |= switch (r.nextInt(6)) { case 0 -> AFTER; case 1 -> BEFORE; default -> 0; };
        if (r.nextInt(3) == 0) f |= PUSHED;
        moving.clear();
        boolean strange = r.nextInt(3) == 0;
        double[] a = { kind == CAMEL ? 0.09F : 0.225F, kind == CAMEL ? 0.42F : 0.7, kind == CAMEL ? 1.5 : kind >= HORSE && kind < CAMEL ? 1.0 : 0.6, 0.08, kind >= HORSE && kind <= CAMEL ? 6 : 3, kind >= HORSE && kind <= CAMEL ? 0.5 : 1 };
        if (strange) a = new double[] { r.nextDouble() * 0.4, r.nextDouble() * 1.2, r.nextDouble() * 1.6, r.nextDouble() * 0.12, r.nextDouble() * 8, r.nextDouble() * 2 };
        double px = x0 + 2 + r.nextDouble() * (nx - 4), py = y0 + (r.nextInt(3) == 0 ? 1 + r.nextInt(5) : 1 + r.nextDouble() * 8), pz = z0 + 2 + r.nextDouble() * (nz - 4);
        double v = r.nextInt(3) == 0 ? 1.2 : 0.2, vx = (r.nextDouble() - 0.5) * v, vy = (r.nextDouble() - 0.6) * v, vz = (r.nextDouble() - 0.5) * v;
        float turned = r.nextFloat() * 360 - 180, fell = r.nextInt(3) == 0 ? r.nextFloat() * 40 : 0;
        int boost = 140 + r.nextInt(841);
        int[] under = new int[effects().size()]; // how strongly the mount is under each, or none
        for (int i = 0; i < under.length; i++) under[i] = kind > CART && r.nextInt(8) == 0 ? r.nextInt(3) : -1;
        o.writeByte(kind); o.writeShort(f); for (double d : a) o.writeDouble(d);
        for (double d : new double[] { px, py, pz, vx, vy, vz }) o.writeDouble(d);
        o.writeFloat(turned); o.writeFloat(fell); o.writeShort(boost); for (int e : under) o.writeByte(e + 1);

        DumpMovement.Vanilla.set(yard, Level.class, "dimensionTypeRegistration", (f & HOT) != 0 ? DumpMovement.nether : DumpMovement.overworld);
        yard.getWorldBorder().setCenter(0, 0); yard.getWorldBorder().setSize(5.9999968E7);
        yard.lacks = false; yard.rains = (f & RAINS) != 0;
        yard.setGameTime(1000);
        about.clear();
        var me = new LocalPlayer(mc, yard, DumpMovement.connection, new StatsCounter(), new ClientRecipeBook(), false, false) {
            @Override public boolean isSpectator() { return false; }
        };
        me.setId(7);
        ((List<?>) DumpMovement.Vanilla.get(me, LocalPlayer.class, "ambientSoundHandlers")).clear();
        me.input = new KeyboardInput(mc.options);
        DumpMovement.Vanilla.set(mc, Minecraft.class, "player", me); DumpMovement.Vanilla.set(mc, Minecraft.class, "cameraEntity", me);
        mc.options.autoJump().set(false);
        me.setPos(px, py, pz);
        if (kind == WALKS) { me.setDeltaMovement(vx, vy, vz); me.fallDistance = fell; }
        about.add(me);
        Entity on = steed(kind);
        if (on != null) {
            on.setId(8);
            if (on instanceof LivingEntity l) {
                var had = List.of(Attributes.MOVEMENT_SPEED, Attributes.JUMP_STRENGTH, Attributes.STEP_HEIGHT, Attributes.GRAVITY, Attributes.SAFE_FALL_DISTANCE, Attributes.FALL_DAMAGE_MULTIPLIER);
                for (int i = 0; i < a.length; i++) l.getAttribute(had.get(i)).setBaseValue(a[i]);
                l.getAttribute(Attributes.SCALE).setBaseValue(1);
                for (int i = 0; i < under.length; i++) if (under[i] >= 0) l.forceAddEffect(new MobEffectInstance(effects().get(i), -1, under[i]), null);
            }
            if ((f & SADDLED) != 0) {
                if (on instanceof AbstractHorse h) flag(h, 4);
                if (on instanceof AbstractHorse h && (f & REARS) != 0) flag(h, 32);
                if (on instanceof Pig p) { ((ItemBasedSteering) DumpMovement.Vanilla.get(p, Pig.class, "steering")).setSaddle(true); me.getInventory().items.set(0, new ItemStack(Items.CARROT_ON_A_STICK)); }
                if (on instanceof Strider p) { ((ItemBasedSteering) DumpMovement.Vanilla.get(p, Strider.class, "steering")).setSaddle(true); me.getInventory().items.set(0, new ItemStack(Items.WARPED_FUNGUS_ON_A_STICK)); }
            }
            if ((f & BOOSTS) != 0 && (on instanceof Pig || on instanceof Strider)) {
                var steering = (ItemBasedSteering) DumpMovement.Vanilla.get(on, on.getClass(), "steering");
                on.getEntityData().set((net.minecraft.network.syncher.EntityDataAccessor<Integer>) DumpMovement.Vanilla.get(steering, ItemBasedSteering.class, "boostTimeAccessor"), boost);
                steering.onSynced();
            }
            if (on instanceof Camel c) { c.resetLastPoseChangeTick(0); if ((f & SITS) != 0) { c.setPose(Pose.SITTING); c.resetLastPoseChangeTick(-900); } }
            on.setPos(px, py, pz); on.setDeltaMovement(vx, vy, vz); on.setYRot(turned); on.setYBodyRot(turned); on.setYHeadRot(turned); on.yRotO = turned; on.fallDistance = fell;
            about.add(on);
            if ((f & BEFORE) != 0) seat(on);
            if (!me.startRiding(on, true)) throw new IllegalStateException("cannot ride " + kind);
            if ((f & AFTER) != 0) seat(on);
            on.positionRider(me);
            ((RandomSource) DumpMovement.Vanilla.get(on, Entity.class, "random")).setSeed(from + 2);
        }
        int others = r.nextInt(kind == WALKS ? 5 : 2);
        o.writeByte(others);
        for (int i = 0; i < others; i++) {
            int what = r.nextInt(4);
            Entity e = what == 0 ? EntityType.COW.create(yard) : what == 1 ? new Boat(yard, 0, 0, 0) : what == 3 ? new RemotePlayer(yard, new com.mojang.authlib.GameProfile(new UUID(0, 1), "someone")) { @Override public boolean isSpectator() { return false; } } : EntityType.ZOMBIE.create(yard);
            double ex = px + (r.nextDouble() - 0.5) * 3, ey = py + (r.nextInt(3) == 0 ? -0.6 : 0), ez = pz + (r.nextDouble() - 0.5) * 3;
            e.setId(20 + i); e.setPos(ex, ey, ez);
            o.writeByte(what); o.writeDouble(ex); o.writeDouble(ey); o.writeDouble(ez);
            about.add(e);
        }
        me.getRandom().setSeed(from); yard.random.setSeed(from + 1);

        float yaw = r.nextFloat() * 360 - 180, pitch = r.nextFloat() * 180 - 90;
        int keys = 0;
        long hash = 0xcbf29ce484222325L;
        var said = new ByteArrayOutputStream(); var s = new DataOutputStream(said);
        DumpMovement.told.setLength(0); DumpMovement.Ran.now.clear();
        o.writeShort(ticks);
        for (int t = 0; t < ticks; t++) {
            boolean looks = t == 0 || r.nextInt(6) == 0;
            if (t == 0 || r.nextInt(6) == 0) keys = (r.nextInt(4) > 0 ? 1 : 0) | (r.nextInt(8) == 0 ? 2 : 0) | (r.nextInt(4) == 0 ? 4 : 0) | (r.nextInt(4) == 0 ? 8 : 0) | (r.nextInt(2) == 0 ? 16 : 0) | (r.nextInt(6) == 0 ? 32 : 0) | (r.nextInt(3) == 0 ? 64 : 0);
            if (looks && t > 0) { yaw = (r.nextFloat() - 0.5F) * 800; pitch = (r.nextFloat() - 0.5F) * 400; } // how far the mouse went
            o.writeByte(keys | (looks ? 128 : 0));
            if (looks) { o.writeFloat(yaw); o.writeFloat(pitch); if (t > 0) me.turn(yaw, pitch); else { me.setYRot(yaw); me.setXRot(pitch); } }
            int acts = on != null && r.nextInt(12) == 0 ? on instanceof LivingEntity && r.nextBoolean() ? KNOCKED : MOVED : 0;
            o.writeByte(acts);
            if (acts == KNOCKED) {
                double power = r.nextDouble() * 1.5, kx, kz;
                do { kx = r.nextDouble() - 0.5; kz = r.nextDouble() - 0.5; } while (kx * kx + kz * kz < 1e-4); // from right where it stands, vanilla picks a side by chance
                for (double d : new double[] { power, kx, kz }) o.writeDouble(d);
                ((LivingEntity) on).knockback(power, kx, kz);
            }
            if (acts == MOVED) {
                double tx = on.getX() + (r.nextDouble() - 0.5) * 2, ty = on.getY() + (r.nextDouble() - 0.5), tz = on.getZ() + (r.nextDouble() - 0.5) * 2;
                float tyaw = r.nextFloat() * 360 - 180, tpitch = r.nextFloat() * 20 - 10;
                for (double d : new double[] { tx, ty, tz }) o.writeDouble(d);
                o.writeFloat(tyaw); o.writeFloat(tpitch);
                on.lerpTo(tx, ty, tz, tyaw, tpitch, 3);
            }
            var k = mc.options;
            k.keyUp.setDown((keys & 1) != 0); k.keyDown.setDown((keys & 2) != 0); k.keyLeft.setDown((keys & 4) != 0); k.keyRight.setDown((keys & 8) != 0);
            k.keyJump.setDown((keys & 16) != 0); k.keyShift.setDown((keys & 32) != 0); k.keySprint.setDown((keys & 64) != 0);
            if ((f & PUSHED) != 0 && t % 6 == 0) fire(o, r, me);
            yard.setGameTime(1000 + t);
            // `ClientLevel.tickNonPassenger`, then `tickPassenger`.
            boolean gone = on == null || on.isRemoved(); // a boat is taken away where it falls out of the world
            if (!gone) { on.setOldPosAndRot(); on.tickCount++; on.tick(); }
            if (on != null && on.isRemoved()) about.remove(on);
            if (!gone && !on.isRemoved()) {
                me.setOldPosAndRot(); me.tickCount++; me.rideTick();
            } else { me.setOldPosAndRot(); me.tickCount++; me.tick(); }
            for (Entity e : about) if (e != me && e != on) {
                if (e instanceof LivingEntity) DumpMovement.Vanilla.call(LivingEntity.class, e, "pushEntities");
                else for (Entity near : yard.getEntities(e, e.getBoundingBox().inflate(0.2F, -0.01F, 0.2F), EntitySelector.pushableBy(e))) if (near == me && !near.hasPassenger(e)) e.push(near);
                e.setDeltaMovement(Vec3.ZERO);
            }
            for (var e : moving.entrySet()) PistonMovingBlockEntity.tick(yard, e.getKey(), yard.getBlockState(e.getKey()), e.getValue());
            var words = new ArrayList<Long>();
            for (Entity e : on == null ? List.<Entity>of(me) : List.of(on, me)) {
                Vec3 at = e.position(), d = e.getDeltaMovement();
                for (double x : new double[] { at.x, at.y, at.z, d.x, d.y, d.z }) words.add(DumpMovement.bits(x));
                words.add(DumpMovement.two(e.getYRot(), e.getXRot()));
                words.add((long) ((e.onGround() ? 1 : 0) | (e.horizontalCollision ? 2 : 0) | (e.isInWater() ? 4 : 0) | (e.isSprinting() ? 8 : 0) | (e.isSwimming() ? 16 : 0) | (e.isUnderWater() ? 32 : 0) | e.getPose().ordinal() << 10));
                words.add(DumpMovement.two(e.fallDistance, e.walkDist));
            }
            words.add(DumpMovement.two(me.getJumpRidingScale(), me.bob));
            words.add(DumpMovement.two(on instanceof Boat b ? b.getRowingTime(0, 1) : 0, on instanceof Boat b ? b.getRowingTime(1, 1) : 0));
            byte[] gave = DumpMovement.told.toString().getBytes(java.nio.charset.StandardCharsets.UTF_8);
            DumpMovement.told.setLength(0);
            for (byte c : gave) hash = (hash ^ (c & 255)) * 0x100000001b3L;
            if (whole) { s.writeInt(gave.length); s.write(gave); }
            for (long w : words) { hash = (hash ^ w) * 0x100000001b3L; if (whole) s.writeLong(w); }
        }
        o.writeLong(hash);
        var ran = DumpMovement.Ran.now;
        o.writeShort(ran.cardinality()); for (int i = ran.nextSetBit(0); i >= 0; i = ran.nextSetBit(i + 1)) o.writeShort(i);
        o.write(said.toByteArray());
    }

    /** `<file> <places> <ticks> <seed> <whole|hashes>` */
    public static void main(String[] args) throws Exception {
        DumpMovement.start();
        var old = DumpMovement.yard;
        DumpMovement.yard = new Yard(DumpMovement.connection, (net.minecraft.client.multiplayer.ClientLevel.ClientLevelData) old.getLevelData(), DumpMovement.overworld);
        DumpMovement.Vanilla.set(DumpMovement.connection, net.minecraft.client.multiplayer.ClientPacketListener.class, "level", DumpMovement.yard);
        DumpMovement.Vanilla.set(Minecraft.getInstance(), Minecraft.class, "level", DumpMovement.yard);
        DumpMovement.ready();
        for (Block one : DumpMovement.kinds) if (DumpMovement.Ran.number.keySet().stream().anyMatch(k -> k.startsWith("block " + BuiltInRegistries.BLOCK.getKey(one).getPath() + " "))) DumpMovement.ruled.addAll(one.getStateDefinition().getPossibleStates());
        int places = Integer.parseInt(args[1]), ticks = Integer.parseInt(args[2]);
        boolean whole = args[4].equals("whole"), kept = args[0].endsWith(".blood");
        Random r = new Random(Long.parseLong(args[3]));
        File to = kept ? new File("ridden.bin") : new File(args[0]);
        try (var o = new DataOutputStream(new BufferedOutputStream(new FileOutputStream(to), 1 << 20))) {
            o.writeInt(places); o.writeByte(whole ? 1 : 0);
            o.writeShort(DumpMovement.Ran.rules.size()); for (String rule : DumpMovement.Ran.rules) o.writeUTF(rule);
            for (int i = 0; i < places; i++) {
                var palette = new ArrayList<BlockState>();
                palette.add((switch (r.nextInt(4)) { case 0 -> Blocks.WATER; case 1 -> Blocks.LAVA; default -> Blocks.STONE; }).defaultBlockState());
                for (int k = 1 + r.nextInt(5); k > 0; k--) palette.add(DumpMovement.any(r));
                ask(o, r, i % KINDS, palette, ticks, whole);
            }
        }
        if (kept) java.nio.file.Files.writeString(java.nio.file.Path.of(args[0]), "/// Written by `tools/dump-movement/run.sh answers` from vanilla 1.21.1's own player; do not edit by hand.\nnamespace voxel_client\n\n"
            + "/// Made-up places, what was ridden there and what the keys did, and the sum of where it all was after every tick; `riding_tests.blood` reads it.\n"
            + "/// @derived net/minecraft/client/player/LocalPlayer.rideTick\npub const RIDING_ANSWERS: str = \"\"\"\n" + Base64.getMimeEncoder(160, new byte[] { 10 }).encodeToString(java.nio.file.Files.readAllBytes(to.toPath())) + "\n\"\"\"\n");
        System.out.println(to.length() + " bytes");
        System.exit(0);
    }
}
