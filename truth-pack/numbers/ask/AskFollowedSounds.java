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
