import com.mojang.blaze3d.platform.Lighting;
import com.mojang.blaze3d.systems.RenderSystem;
import com.mojang.blaze3d.vertex.*;
import io.netty.buffer.*;
import java.io.*;
import java.nio.file.Path;
import java.util.*;
import net.minecraft.client.ClientRecipeBook;
import net.minecraft.client.player.LocalPlayer;
import net.minecraft.client.renderer.*;
import net.minecraft.client.renderer.texture.OverlayTexture;
import net.minecraft.client.resources.model.BakedModel;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.registries.*;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.stats.StatsCounter;
import net.minecraft.world.InteractionHand;
import net.minecraft.world.entity.LivingEntity;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.item.*;
import net.minecraft.world.item.alchemy.*;
import net.minecraft.world.item.component.*;
import org.joml.Vector3f;

/** Every item as it is held in either hand, at rest, swung and in use, and as it lies in a slot. */
final class AskItems {
    /** `renderHandsWithItems` wants the game's own kind of buffers; these pass everything on to the list. */
    static final class Passing extends MultiBufferSource.BufferSource {
        final Drawing to;
        Passing(Drawing to) { super(null, new LinkedHashMap<>()); this.to = to; }
        @Override public VertexConsumer getBuffer(RenderType t) { return to.getBuffer(t); }
        @Override public void endBatch() {} @Override public void endLastBatch() {} @Override public void endBatch(RenderType t) {}
    }

    record Held(String thing, String kind, ItemStack main, ItemStack off, int using, int ticks, float swing, float raised) {}
    /** A case that is asked, to be drawn once more to see how. */
    record Kept(Held held, byte[] drawn) implements Steps.Drawn { public byte[] draw() throws Exception { return hands(held); } @Override public String toString() { return held.thing + " " + held.kind; } }
    static Stage stage;
    static LocalPlayer me;
    static ItemInHandRenderer hands;

    static Item item(String id) { return AskEntities.item(id); }
    static ItemStack stack(String id) { return new ItemStack(item(id)); }
    static byte[] wire(ItemStack s) {
        var b = new RegistryFriendlyByteBuf(Unpooled.buffer(), Stage.access);
        ItemStack.OPTIONAL_STREAM_CODEC.encode(b, s);
        return ByteBufUtil.getBytes(b);
    }

    /** Stacks that look unlike their item's plain one. */
    static Map<String, ItemStack> changed() {
        Map<String, ItemStack> m = new LinkedHashMap<>();
        for (String id : List.of("diamond_sword", "bow", "book", "golden_helmet", "shield", "trident")) { ItemStack s = stack(id); s.set(DataComponents.ENCHANTMENT_GLINT_OVERRIDE, true); m.put("enchanted " + id, s); }
        for (var p : List.of(Potions.HEALING, Potions.SWIFTNESS, Potions.NIGHT_VISION)) for (String id : List.of("potion", "splash_potion", "lingering_potion", "tipped_arrow"))
            m.put(p.unwrapKey().orElseThrow().location().getPath() + " " + id, PotionContents.createItemStack(item(id), p));
        for (String id : List.of("leather_helmet", "leather_chestplate", "leather_boots", "leather_horse_armor", "wolf_armor")) m.put("red " + id, AskEntities.dyed(item(id), 0xb02e26));
        ItemStack loaded = stack("crossbow"); loaded.set(DataComponents.CHARGED_PROJECTILES, ChargedProjectiles.of(stack("arrow"))); m.put("charged crossbow", loaded);
        ItemStack rocket = stack("crossbow"); rocket.set(DataComponents.CHARGED_PROJECTILES, ChargedProjectiles.of(stack("firework_rocket"))); m.put("crossbow with a rocket", rocket);
        ItemStack star = stack("firework_star"); star.set(DataComponents.FIREWORK_EXPLOSION, new FireworkExplosion(FireworkExplosion.Shape.STAR, it.unimi.dsi.fastutil.ints.IntList.of(0xb02e26), it.unimi.dsi.fastutil.ints.IntList.of(), false, false)); m.put("red firework_star", star);
        ItemStack elytra = stack("elytra"); elytra.setDamageValue(elytra.getMaxDamage() - 1); m.put("broken elytra", elytra);
        ItemStack light = stack("light"); light.set(DataComponents.BLOCK_STATE, BlockItemStateProperties.EMPTY.with(net.minecraft.world.level.block.LightBlock.LEVEL, 4)); m.put("light of level 4", light);
        return m;
    }

    static final List<Held> held = new ArrayList<>();
    static void hold(String thing, String kind, ItemStack main, ItemStack off, int using, int ticks, float swing, float raised) { held.add(new Held(thing, kind, main, off, using, ticks, swing, raised)); }

    static void questions(Map<String, ItemStack> all) {
        ItemStack none = ItemStack.EMPTY;
        hold("nothing", "in the main hand", none, none, 0, 0, 0, 1);
        all.forEach((name, s) -> hold(name, "in the main hand", s, none, 0, 0, 0, 1));
        for (String id : List.of("nothing", "stone", "diamond_sword", "apple", "torch", "shield")) {
            ItemStack s = id.equals("nothing") ? none : all.get(id);
            for (float f : new float[] { 0.2f, 0.5f, 0.8f }) hold(id, "swung", s, none, 0, 0, f, 1);
            hold(id, "half raised", s, none, 0, 0, 0, 0.5f);
        }
        for (String id : List.of("shield", "torch", "totem_of_undying", "lantern", "stone", "oak_stairs", "diamond_sword", "apple", "bow", "crossbow", "trident", "white_banner", "filled_map", "chest", "skeleton_skull", "spyglass", "enchanted diamond_sword", "healing potion"))
            for (String with : List.of("nothing", "diamond_sword")) hold(id, "in the off hand beside " + with, with.equals("nothing") ? none : all.get(with), all.get(id), 0, 0, 0, 1);
        Map<String, int[]> uses = new LinkedHashMap<>();
        uses.put("bow", new int[] { 2, 8, 15, 30 }); uses.put("crossbow", new int[] { 5, 15, 24 }); uses.put("trident", new int[] { 5, 20 }); uses.put("shield", new int[] { 10 });
        uses.put("golden_apple", new int[] { 2, 10, 25 }); uses.put("healing potion", new int[] { 10, 25 }); uses.put("honey_bottle", new int[] { 20 }); uses.put("milk_bucket", new int[] { 20 });
        uses.put("spyglass", new int[] { 10 }); uses.put("brush", new int[] { 3, 12 }); uses.put("goat_horn", new int[] { 10 });
        uses.forEach((id, ticks) -> { for (int t : ticks) {
            hold(id, "used for " + t + " ticks", all.get(id), none, 1, t, 0, 1);
            hold(id, "used in the off hand for " + t + " ticks", none, all.get(id), 2, t, 0, 1);
        } });
        for (String id : List.of("bow", "charged crossbow", "shield")) hold(id, "beside a torch", all.get(id), all.get("torch"), 0, 0, 0, 1);
        hold("bow", "drawn beside a torch", all.get("bow"), all.get("torch"), 1, 10, 0, 1);
        hold("diamond_sword", "beside a raised shield", all.get("diamond_sword"), all.get("shield"), 2, 10, 0, 1);
    }

    static byte[] hands(Held h) throws Exception {
        me.getInventory().selected = 0;
        me.getInventory().items.set(0, h.main); me.getInventory().offhand.set(0, h.off);
        me.stopUsingItem();
        Vanilla.set(me, LivingEntity.class, "useItem", ItemStack.EMPTY);
        if (h.using > 0) {
            InteractionHand hand = h.using == 1 ? InteractionHand.MAIN_HAND : InteractionHand.OFF_HAND;
            me.startUsingItem(hand);
            Vanilla.set(me, LivingEntity.class, "useItemRemaining", me.getItemInHand(hand).getUseDuration(me) - h.ticks);
        }
        me.attackAnim = me.oAttackAnim = h.swing; me.swingingArm = InteractionHand.MAIN_HAND;
        Class<?> c = ItemInHandRenderer.class;
        Vanilla.set(hands, c, "mainHandItem", h.main); Vanilla.set(hands, c, "offHandItem", h.off);
        for (String f : new String[] { "mainHandHeight", "oMainHandHeight" }) Vanilla.set(hands, c, f, h.raised);
        for (String f : new String[] { "offHandHeight", "oOffHandHeight" }) Vanilla.set(hands, c, f, 1f);
        Drawing d = new Drawing();
        PoseStack pose = Steps.stack();
        pose.mulPose(Drawing.camera.rotation()); // `renderItemInHand` undoes the view's turn, so corners and normals are the world's
        hands.renderHandsWithItems(1f, pose, new Passing(d), me, LightTexture.pack(0, 15));
        return Steps.quads(d);
    }

    static Vector3f[] lights() { return (Vector3f[]) Vanilla.UNSAFE.getObject(Vanilla.UNSAFE.staticFieldBase(Vanilla.field(RenderSystem.class, "shaderLightDirections")), Vanilla.UNSAFE.staticFieldOffset(Vanilla.field(RenderSystem.class, "shaderLightDirections"))); }

    /** `GuiGraphics.renderItem`, about the slot's middle: a GUI pixel is one block, down is down. */
    static byte[] slot(ItemStack s) throws Exception {
        BakedModel model = Drawing.items.getModel(s, stage, me, 0);
        PoseStack pose = new PoseStack();
        pose.scale(16, -16, 16);
        if (model.usesBlockLight()) Lighting.setupFor3DItems(); else Lighting.setupForFlatItems();
        Drawing d = new Drawing();
        Drawing.items.render(s, ItemDisplayContext.GUI, false, pose, d, 15728880, OverlayTexture.NO_OVERLAY, model);
        var body = new ByteArrayOutputStream(); var o = new DataOutputStream(body);
        for (Vector3f v : lights()) { o.writeFloat(v.x); o.writeFloat(v.y); o.writeFloat(v.z); }
        o.write(d.quads());
        return body.toByteArray();
    }

    static void words(DataOutputStream o) throws IOException { o.writeShort(Drawing.words.size()); for (String w : Drawing.words.keySet()) o.writeUTF(w); Drawing.words.clear(); }

    public static void main(String[] args) throws Exception {
        Vanilla.start();
        stage = Stage.start();
        var mc = Vanilla.minecraft;
        UUID who = new UUID(0, 0); // whoever vanilla gives Steve's skin
        for (long i = 0; !net.minecraft.client.resources.DefaultPlayerSkin.get(who).texture().getPath().endsWith("wide/steve.png"); i++) who = new UUID(0, i);
        Vanilla.set(Stage.connection, net.minecraft.client.multiplayer.ClientPacketListener.class, "localGameProfile", new com.mojang.authlib.GameProfile(who, "Steve"));
        me = new LocalPlayer(mc, stage, Stage.connection, new StatsCounter(), new ClientRecipeBook(), false, false);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "player", me);
        me.setPos(Stage.X, Stage.Y, Stage.Z);
        // Skin settings start with every part on; the server tells the player so itself. Without them the arm has no sleeve.
        me.getEntityData().set((net.minecraft.network.syncher.EntityDataAccessor<Byte>) Vanilla.get(null, net.minecraft.world.entity.player.Player.class, "DATA_PLAYER_MODE_CUSTOMISATION"), (byte) 127);
        me.setYRot(Drawing.VIEW_YAW); me.setXRot(Drawing.VIEW_PITCH); me.yRotO = me.getYRot(); me.xRotO = me.getXRot();
        me.xBob = me.xBobO = me.getXRot(); me.yBob = me.yBobO = me.getYRot();
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "gameRenderer", Vanilla.blank(GameRenderer.class)); // only asked whether it takes a panorama
        Vanilla.set(null, RenderSystem.class, "renderThread", Thread.currentThread());
        hands = new ItemInHandRenderer(mc, Drawing.entities, Drawing.items);

        Map<String, ItemStack> all = new LinkedHashMap<>();
        for (Item i : BuiltInRegistries.ITEM) if (i != Items.AIR) all.put(AskEntities.name(i), new ItemStack(i));
        all.putAll(changed());
        questions(all);

        Path to = Path.of(args[0]);
        Map<String, Set<String>> left = new TreeMap<>();
        var asked = new ByteArrayOutputStream(); var q = new DataOutputStream(asked);
        var said = new ByteArrayOutputStream(); var o = new DataOutputStream(said);
        var body = new ByteArrayOutputStream(); var b = new DataOutputStream(body);
        int n = 0;
        List<Kept> kept = new ArrayList<>();
        for (Held h : held) {
            byte[] drawn;
            try { drawn = hands(h); if (!Arrays.equals(drawn, hands(h)) || !Arrays.equals(drawn, hands(h))) { left.computeIfAbsent("random in the hand", k -> new TreeSet<>()).add(h.thing); continue; } }
            catch (RuntimeException e) { left.computeIfAbsent("hand: " + e + " " + Arrays.stream(e.getStackTrace()).limit(3).toList(), k -> new TreeSet<>()).add(h.thing + " " + h.kind); continue; }
            for (ItemStack s : new ItemStack[] { h.main, h.off }) { byte[] w = wire(s); q.writeShort(w.length); q.write(w); }
            q.writeByte(h.using); q.writeShort(h.ticks); q.writeInt(Float.floatToIntBits(h.swing)); q.writeInt(Float.floatToIntBits(h.raised));
            b.writeUTF(h.thing); b.writeUTF(h.kind); b.writeUTF("ItemInHandRenderer.renderArmWithItem"); b.write(drawn);
            kept.add(new Kept(h, drawn));
            n++;
        }
        write(to, "hands", n, asked, said, body);
        System.out.println("hands " + n + ", raw " + said.size());

        asked.reset(); said.reset(); body.reset();
        me.getInventory().items.set(0, ItemStack.EMPTY); me.getInventory().offhand.set(0, ItemStack.EMPTY); me.stopUsingItem();
        n = 0;
        for (var e : all.entrySet()) {
            byte[] drawn;
            try { drawn = slot(e.getValue()); if (!Arrays.equals(drawn, slot(e.getValue())) || !Arrays.equals(drawn, slot(e.getValue()))) { left.computeIfAbsent("random in a slot", k -> new TreeSet<>()).add(e.getKey()); continue; } }
            catch (RuntimeException x) { left.computeIfAbsent("slot: " + x + " " + Arrays.stream(x.getStackTrace()).limit(3).toList(), k -> new TreeSet<>()).add(e.getKey()); continue; }
            byte[] w = wire(e.getValue()); q.writeShort(w.length); q.write(w);
            b.writeUTF(e.getKey()); b.write(drawn);
            n++;
        }
        write(to, "slots", n, asked, said, body);
        System.out.println("slots " + n + ", raw " + said.size());
        me.stopUsingItem();
        Steps.write(to.resolve("hands.how.gz"), kept);
        left.forEach((why, what) -> System.out.println("not asked, " + why + ": " + what));
    }

    static void write(Path to, String family, int n, ByteArrayOutputStream asked, ByteArrayOutputStream said, ByteArrayOutputStream body) throws IOException {
        var o = new DataOutputStream(said);
        o.writeInt(n); body.writeTo(o); words(o);
        var whole = new ByteArrayOutputStream(); new DataOutputStream(whole).writeInt(n); asked.writeTo(whole);
        AskEntities.write(to.resolve(family + ".asked.gz"), whole); AskEntities.write(to.resolve(family + ".said.gz"), said);
    }
}
