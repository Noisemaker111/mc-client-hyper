import com.mojang.blaze3d.font.*;
import com.mojang.blaze3d.platform.*;
import com.mojang.blaze3d.systems.RenderSystem;
import com.mojang.blaze3d.vertex.*;
import io.netty.buffer.*;
import java.io.*;
import java.nio.file.Path;
import java.util.*;
import net.minecraft.client.*;
import net.minecraft.client.gui.*;
import net.minecraft.client.gui.font.*;
import net.minecraft.client.gui.font.glyphs.*;
import net.minecraft.client.gui.screens.Screen;
import net.minecraft.client.gui.screens.inventory.InventoryScreen;
import net.minecraft.client.multiplayer.*;
import net.minecraft.client.player.LocalPlayer;
import net.minecraft.client.renderer.*;
import net.minecraft.client.renderer.texture.*;
import net.minecraft.client.resources.*;
import net.minecraft.client.resources.model.BakedModel;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.registries.*;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.chat.Component;
import net.minecraft.network.protocol.game.*;
import net.minecraft.resources.ResourceLocation;
import net.minecraft.server.packs.resources.ResourceManager;
import net.minecraft.stats.StatsCounter;
import net.minecraft.world.InteractionHand;
import net.minecraft.world.effect.MobEffectInstance;
import net.minecraft.world.entity.LivingEntity;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.inventory.AbstractContainerMenu;
import net.minecraft.world.item.*;
import net.minecraft.world.item.alchemy.*;
import net.minecraft.world.item.component.*;
import net.minecraft.world.item.crafting.RecipeManager;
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

    /** How many times larger than life the hands are written down, for what is too small on them. */
    static float size = 1;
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
        if (size != 1) pose.scale(size, size, size);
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

    /** The viewer, in the level, with the hands they see. */
    static void ready() throws Exception {
        Vanilla.start();
        stage = Stage.start();
        var mc = Vanilla.minecraft;
        UUID who = new UUID(0, 0); // whoever vanilla gives Steve's skin
        for (long i = 0; !net.minecraft.client.resources.DefaultPlayerSkin.get(who).texture().getPath().endsWith("wide/steve.png"); i++) who = new UUID(0, i);
        Vanilla.set(Stage.connection, net.minecraft.client.multiplayer.ClientPacketListener.class, "localGameProfile", new com.mojang.authlib.GameProfile(who, "Steve"));
        me = new LocalPlayer(mc, stage, Stage.connection, new StatsCounter(), new ClientRecipeBook(), false, false);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "player", me);
        me.setPos(Stage.X, Stage.Y, Stage.Z);
        me.setId(1); // as the server would number them: a compass with nowhere to point turns by its holder's number
        // Skin settings start with every part on; the server tells the player so itself. Without them the arm has no sleeve.
        me.getEntityData().set((net.minecraft.network.syncher.EntityDataAccessor<Byte>) Vanilla.get(null, net.minecraft.world.entity.player.Player.class, "DATA_PLAYER_MODE_CUSTOMISATION"), (byte) 127);
        me.setYRot(Drawing.VIEW_YAW); me.setXRot(Drawing.VIEW_PITCH); me.yRotO = me.getYRot(); me.xRotO = me.getXRot();
        me.xBob = me.xBobO = me.getXRot(); me.yBob = me.yBobO = me.getYRot();
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "gameRenderer", Vanilla.blank(GameRenderer.class)); // only asked whether it takes a panorama
        Vanilla.set(null, RenderSystem.class, "renderThread", Thread.currentThread());
        hands = new ItemInHandRenderer(mc, Drawing.entities, Drawing.items);
    }

    public static void main(String[] args) throws Exception {
        ready();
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
        Screens.write(to);
    }

    static void write(Path to, String family, int n, ByteArrayOutputStream asked, ByteArrayOutputStream said, ByteArrayOutputStream body) throws IOException {
        var o = new DataOutputStream(said);
        o.writeInt(n); body.writeTo(o); words(o);
        var whole = new ByteArrayOutputStream(); new DataOutputStream(whole).writeInt(n); asked.writeTo(whole);
        AskEntities.write(to.resolve(family + ".asked.gz"), whole); AskEntities.write(to.resolve(family + ".said.gz"), said);
    }
}

/**
 * Which pixels of each recorded screen and HUD are vanilla's own: its Gui and its screens are drawn from what the server sent in that scene,
 * and a pixel counts where something solid lands on it. Everywhere else the recorded picture shows the world, which no picture may judge.
 */
final class Screens {
    static final int W = 640, H = 360; // the recordings' window, in GUI pixels: 1280 x 720 at scale 2
    private static final Class<?> MC = Minecraft.class, NET = ClientPacketListener.class;
    static final Map<Integer, Texture> byId = new HashMap<>();

    /** A texture that is only ever looked at here: its colour at a place, or 0. */
    static final class Texture extends AbstractTexture {
        final int number = byId.size() + 1;
        final ResourceLocation where;
        NativeImage image; int left, top, wide, high; // a glyph is a part of its image
        boolean asked, white, made; // made: by the game as it runs, from no file
        private TextureAtlasSprite last; // the next pixel is mostly in the same one
        Texture(ResourceLocation where) { this.where = where; byId.put(number, this); }
        @Override public void load(ResourceManager r) {}
        @Override public int getId() { return number; }
        @Override public void setFilter(boolean blur, boolean mip) {}
        @Override public void bind() {}
        int at(float u, float v) throws IOException {
            if (white) return -1;
            if (where.getPath().contains("enchanted_glint")) return 0; // a shimmer added to an item that is there already
            Map<ResourceLocation, TextureAtlasSprite> sprites = Vanilla.atlases.get(where);
            if (sprites != null) {
                if (last == null || !(u >= last.getU0() && u < last.getU1() && v >= last.getV0() && v < last.getV1())) {
                    last = null;
                    for (TextureAtlasSprite s : sprites.values()) if (u >= s.getU0() && u < s.getU1() && v >= s.getV0() && v < s.getV1()) { last = s; break; }
                }
                if (last != null) {
                    TextureAtlasSprite s = last;
                    NativeImage i = (NativeImage) Vanilla.get(s.contents(), SpriteContents.class, "originalImage");
                    return i.getPixelRGBA((int) ((u - s.getU0()) / (s.getU1() - s.getU0()) * s.contents().width()), (int) ((v - s.getV0()) / (s.getV1() - s.getV0()) * s.contents().height()));
                }
                return 0;
            }
            if (image == null && !asked) {
                asked = true;
                try (InputStream in = Vanilla.resources.open(where)) { image = NativeImage.read(in); }
                wide = image.getWidth(); high = image.getHeight();
            }
            return image.getPixelRGBA(left + Math.clamp((int) (u * wide), 0, wide - 1), top + Math.clamp((int) (v * high), 0, high - 1));
        }
    }
    static final class Textures extends TextureManager {
        final Map<ResourceLocation, AbstractTexture> all = new HashMap<>();
        Textures() { super(Vanilla.resources); }
        @Override public AbstractTexture getTexture(ResourceLocation l) { return all.computeIfAbsent(l, Texture::new); }
        @Override public AbstractTexture getTexture(ResourceLocation l, AbstractTexture d) { return getTexture(l); }
        @Override public void bindForSetup(ResourceLocation l) {}
        @Override public void register(ResourceLocation l, AbstractTexture t) {
            if (!(t instanceof DynamicTexture d)) return;
            Texture own = new Texture(l); own.image = d.getPixels(); own.wide = own.image.getWidth(); own.high = own.image.getHeight(); own.made = true;
            all.put(l, own);
        }
    }
    /** Vanilla's font with each letter a texture of its own. */
    static final class Letters extends FontSet {
        private final List<GlyphProvider> from = new ArrayList<>();
        private final Map<Integer, BakedGlyph> baked = new HashMap<>();
        private final Textures textures; private final ResourceLocation name;
        /** Whether a letter is only as wide as what is drawn of it: the rest of its picture is clear. */
        boolean cut;
        Letters(Textures textures, ResourceLocation name, List<GlyphProvider.Conditional> providers) {
            super(textures, name); this.textures = textures; this.name = name;
            for (var p : providers.reversed()) if (p.filter().apply(Set.of())) from.add(p.provider());
        }
        private GlyphInfo info(int c) { for (var p : from) { GlyphInfo g = p.getGlyph(c); if (g != null) return g; } return SpecialGlyphs.MISSING; }
        @Override public GlyphInfo getGlyphInfo(int c, boolean fishy) { return info(c); }
        @Override public BakedGlyph getRandomGlyph(GlyphInfo g) { return getGlyph('x'); }
        @Override public BakedGlyph getGlyph(int c) {
            return baked.computeIfAbsent(c, k -> {
                GlyphInfo g = info(c);
                return g.bake(s -> {
                    if (!g.getClass().getSimpleName().equals("Glyph") || !g.getClass().getName().contains("BitmapProvider")) throw new IllegalStateException("no picture of letter " + c + " in " + g.getClass());
                    ResourceLocation at = ResourceLocation.withDefaultNamespace("letter/" + name.getPath() + "/" + c);
                    Texture t = (Texture) textures.getTexture(at);
                    t.image = (NativeImage) Vanilla.call(g.getClass(), g, "image");
                    t.left = (Integer) Vanilla.call(g.getClass(), g, "offsetX"); t.top = (Integer) Vanilla.call(g.getClass(), g, "offsetY");
                    t.wide = s.getPixelWidth(); t.high = s.getPixelHeight();
                    int ink = cut ? Math.max(1, Math.min(t.wide, (int) g.getAdvance() - 1)) : t.wide;
                    return new BakedGlyph(GlyphRenderTypes.createForColorTexture(at), 0, (float) ink / t.wide, 0, 1, s.getLeft(), s.getLeft() + (s.getRight() - s.getLeft()) * ink / t.wide, s.getTop(), s.getBottom());
                });
            });
        }
        @Override public BakedGlyph whiteGlyph() {
            ResourceLocation at = ResourceLocation.withDefaultNamespace("white"); // under a line, or through one
            ((Texture) textures.getTexture(at)).white = true;
            return new BakedGlyph(GlyphRenderTypes.createForColorTexture(at), 0, 1, 0, 1, 0, 1, 0, 1);
        }
    }
    static final class Lamp extends LightTexture { Lamp() { super(null, null); } @Override public void turnOnLightLayer() {} @Override public void turnOffLightLayer() {} }
    static final class Hurt extends OverlayTexture { @Override public void setupOverlayColor() {} @Override public void teardownOverlayColor() {} }
    static final class Silent extends GameNarrator { Silent(Minecraft m) { super(m); } @Override public boolean isActive() { return false; } @Override public void sayNow(String s) {} @Override public void sayNow(Component c) {} @Override public void say(Component c) {} }

    @SuppressWarnings("unchecked")
    private static TextureAtlas atlas(String id) throws Exception {
        if (id.equals("gui")) Vanilla.atlas(id, id, 0, (java.util.Collection<net.minecraft.server.packs.metadata.MetadataSectionSerializer<?>>) Vanilla.get(null, GuiSpriteManager.class, "METADATA_SECTIONS"));
        else Vanilla.atlas(id, id, 0);
        ResourceLocation at = ResourceLocation.withDefaultNamespace("textures/atlas/" + id + ".png");
        TextureAtlas a = Vanilla.blank(TextureAtlas.class);
        Vanilla.set(a, TextureAtlas.class, "texturesByName", Vanilla.atlases.get(at));
        Vanilla.set(a, TextureAtlas.class, "missingSprite", Vanilla.missing.get(at));
        Vanilla.set(a, TextureAtlas.class, "location", at);
        return a;
    }
    @SuppressWarnings("unchecked")
    static Map<ResourceLocation, FontSet> fonts(Textures textures, boolean cut) throws Exception {
        Object loaded = ((java.util.concurrent.CompletableFuture<?>) Vanilla.call(FontManager.class, Vanilla.blank(FontManager.class), "prepare", Vanilla.resources, Vanilla.HERE)).get();
        Map<ResourceLocation, FontSet> fonts = new HashMap<>();
        ((Map<ResourceLocation, List<GlyphProvider.Conditional>>) Vanilla.call(loaded.getClass(), loaded, "fontSets")).forEach((k, v) -> { var l = new Letters(textures, k, v); l.cut = cut; fonts.put(k, l); });
        return fonts;
    }
    @SuppressWarnings("unchecked")
    static void start() throws Exception {
        var mc = Vanilla.minecraft;
        Vanilla.set(null, RenderSystem.class, "renderThread", Thread.currentThread());
        Tesselator.init();
        var textures = new Textures();
        Vanilla.set(mc, MC, "textureManager", textures);
        var window = Vanilla.blank(Window.class);
        for (String f : new String[] { "width", "framebufferWidth" }) Vanilla.set(window, Window.class, f, 2 * W);
        for (String f : new String[] { "height", "framebufferHeight" }) Vanilla.set(window, Window.class, f, 2 * H);
        Vanilla.UNSAFE.putDouble(window, Vanilla.UNSAFE.objectFieldOffset(Vanilla.field(Window.class, "guiScale")), 2.0);
        Vanilla.set(window, Window.class, "guiScaledWidth", W); Vanilla.set(window, Window.class, "guiScaledHeight", H);
        Vanilla.set(mc, MC, "window", window);
        var fonts = fonts(textures, false);
        Vanilla.set(mc, MC, "font", new Font(fonts::get, false));
        Vanilla.set(mc, MC, "fontFilterFishy", new Font(fonts::get, true));
        var sprites = Vanilla.blank(GuiSpriteManager.class);
        Vanilla.set(sprites, TextureAtlasHolder.class, "textureAtlas", atlas("gui"));
        Vanilla.set(mc, MC, "guiSprites", sprites);
        var icons = Vanilla.blank(MobEffectTextureManager.class);
        Vanilla.set(icons, TextureAtlasHolder.class, "textureAtlas", atlas("mob_effects"));
        Vanilla.set(mc, MC, "mobEffectTextures", icons);
        var renderer = Vanilla.blank(GameRenderer.class);
        for (var f : GameRenderer.class.getDeclaredFields()) {
            if (f.getType() == LightTexture.class) Vanilla.set(renderer, GameRenderer.class, f.getName(), Vanilla.blank(Lamp.class));
            if (f.getType() == OverlayTexture.class) Vanilla.set(renderer, GameRenderer.class, f.getName(), Vanilla.blank(Hurt.class));
        }
        Vanilla.set(mc, MC, "gameRenderer", renderer);
        for (var f : MC.getDeclaredFields()) if (f.getType() == DeltaTracker.Timer.class) Vanilla.set(mc, MC, f.getName(), new DeltaTracker.Timer(20f, 0L, t -> t));
        Vanilla.set(mc, MC, "commandHistory", new CommandHistory(Path.of("/nonexistent")));
        Vanilla.set(mc, MC, "chatListener", new net.minecraft.client.multiplayer.chat.ChatListener(mc));
        Vanilla.set(mc, MC, "reportingContext", Vanilla.blank(net.minecraft.client.multiplayer.chat.report.ReportingContext.class));
        Vanilla.set(mc, MC, "lastInputType", InputType.NONE);
        Vanilla.set(mc, MC, "narrator", Vanilla.blank(Silent.class));
        Vanilla.set(mc, MC, "mouseHandler", Vanilla.blank(MouseHandler.class)); // it holds no button down
        Vanilla.set(Stage.connection, NET, "localGameProfile", new com.mojang.authlib.GameProfile(new UUID(0, 0), "TruthRecorder"));
        Vanilla.set(Stage.connection, NET, "recipeManager", new RecipeManager(Stage.access));
        BufferUploader.KEPT.clear();
    }

    /** The window, four of its pixels to a GUI pixel: where something solid was drawn, and what colour stands there now. */
    static final class Glass {
        final byte[] solid = new byte[4 * W * H]; // 0 the world, 1 of a known colour, 2 lit by a lamp, so its colour is not worked out here
        final float[] colour = new float[3 * 4 * W * H];
        boolean same(Glass o, int i) { return solid[i] == o.solid[i] && colour[3 * i] == o.colour[3 * i] && colour[3 * i + 1] == o.colour[3 * i + 1] && colour[3 * i + 2] == o.colour[3 * i + 2]; }
        void put(int i, float r, float g, float b, float a, boolean lit) {
            if (a >= 254) solid[i] = (byte) (lit ? 2 : 1);
            a /= 255;
            colour[3 * i] += (r - colour[3 * i]) * a; colour[3 * i + 1] += (g - colour[3 * i + 1]) * a; colour[3 * i + 2] += (b - colour[3 * i + 2]) * a;
        }
    }
    /** Paints what was drawn since the last time. */
    private static void paint(Glass window) throws IOException {
        for (Object[] kept : BufferUploader.KEPT) {
            MeshData mesh = (MeshData) kept[0];
            Texture texture = byId.get((Integer) kept[1]);
            var state = mesh.drawState(); var format = state.format(); var bytes = mesh.vertexBuffer().order(java.nio.ByteOrder.nativeOrder());
            if (state.mode() != VertexFormat.Mode.QUADS) throw new IllegalStateException("drawn in " + state.mode());
            int[] only = kept[3] == null ? new int[] { 0, 0, 2 * W, 2 * H } : (int[]) kept[3];
            boolean uv = format.contains(VertexFormatElement.UV0), coloured = format.contains(VertexFormatElement.COLOR);
            int[] tint = { -1, -1, -1, -1 };
            float[] whole = (float[]) kept[2];
            float[] x = new float[4], y = new float[4], u = new float[4], v = new float[4], a = new float[4];
            for (int q = 0; q + 3 < state.vertexCount(); q += 4) {
                for (int i = 0; i < 4; i++) {
                    int at = bytes.position() + (q + i) * format.getVertexSize();
                    x[i] = 2 * bytes.getFloat(at); y[i] = 2 * bytes.getFloat(at + 4);
                    if (uv) { int t = at + format.getOffset(VertexFormatElement.UV0); u[i] = bytes.getFloat(t); v[i] = bytes.getFloat(t + 4); }
                    if (coloured) tint[i] = bytes.getInt(at + format.getOffset(VertexFormatElement.COLOR));
                    a[i] = whole[3] * (coloured ? bytes.get(at + format.getOffset(VertexFormatElement.COLOR) + 3) & 255 : 255);
                }
                for (int[] t : new int[][] { { 0, 1, 2 }, { 2, 3, 0 } }) {
                    int i = t[0], j = t[1], k = t[2];
                    float area = (x[j] - x[i]) * (y[k] - y[i]) - (x[k] - x[i]) * (y[j] - y[i]);
                    if (area == 0) continue;
                    int right = Math.min(2 * W - 1, (int) Math.max(x[i], Math.max(x[j], x[k]))), low = Math.min(2 * H - 1, (int) Math.max(y[i], Math.max(y[j], y[k])));
                    for (int py = Math.max(0, (int) Math.min(y[i], Math.min(y[j], y[k]))); py <= low; py++) for (int px = Math.max(0, (int) Math.min(x[i], Math.min(x[j], x[k]))); px <= right; px++) {
                        float cx = px + 0.5f, cy = py + 0.5f;
                        float bj = ((cx - x[i]) * (y[k] - y[i]) - (x[k] - x[i]) * (cy - y[i])) / area, bk = ((x[j] - x[i]) * (cy - y[i]) - (cx - x[i]) * (y[j] - y[i])) / area, bi = 1 - bj - bk;
                        if (bi < 0 || bj < 0 || bk < 0 || px < only[0] || px >= only[0] + only[2] || 2 * H - 1 - py < only[1] || 2 * H - 1 - py >= only[1] + only[3]) continue;
                        float alpha = bi * a[i] + bj * a[j] + bk * a[k];
                        int texel = uv ? texture.at(bi * u[i] + bj * u[j] + bk * u[k], bi * v[i] + bj * v[j] + bk * v[k]) : -1;
                        float[] c = new float[3];
                        for (int d = 0; d < 3; d++) c[d] = (texel >> 8 * d & 255) / 255f * whole[d] * (bi * (tint[i] >> 8 * d & 255) + bj * (tint[j] >> 8 * d & 255) + bk * (tint[k] >> 8 * d & 255));
                        window.put(py * 2 * W + px, c[0], c[1], c[2], alpha * (texel >>> 24) / 255, format.contains(VertexFormatElement.NORMAL));
                    }
                }
            }
            mesh.close();
        }
        BufferUploader.KEPT.clear();
    }

    /** Whoever sits at the window: a player who has just joined, told by packets what to show. */
    static final class Seat {
        final Minecraft mc = Vanilla.minecraft; final ClientPacketListener client = Stage.connection;
        final LocalPlayer me; final Gui gui; final MultiPlayerGameMode mode = Vanilla.blank(MultiPlayerGameMode.class);
        Screen screen; AbstractContainerMenu menu; int self = -1;
        final net.minecraft.network.codec.StreamCodec<ByteBuf, net.minecraft.network.protocol.Packet<? super ClientGamePacketListener>> codec = GameProtocols.CLIENTBOUND_TEMPLATE.bind(RegistryFriendlyByteBuf.decorator(Stage.access)).codec();
        Seat() {
            Vanilla.set(client, NET, "scoreboard", new net.minecraft.world.scores.Scoreboard());
            me = new LocalPlayer(mc, (Stage) mc.level, client, new StatsCounter(), new ClientRecipeBook(), false, false);
            Vanilla.set(mc, MC, "player", me); Vanilla.set(mc, MC, "cameraEntity", me);
            Vanilla.set(mode, MultiPlayerGameMode.class, "localPlayerMode", net.minecraft.world.level.GameType.SURVIVAL);
            Vanilla.set(mc, MC, "gameMode", mode);
            gui = new Gui(mc);
            Vanilla.set(mc, MC, "gui", gui);
            menu = me.inventoryMenu;
        }
        /** False when it is nothing a screen or the HUD is drawn from. */
        boolean told(net.minecraft.network.protocol.Packet<?> packet) throws Exception {
            switch (packet) {
            case ClientboundLoginPacket p -> { self = p.playerId(); me.setId(self); Vanilla.set(mode, MultiPlayerGameMode.class, "localPlayerMode", p.commonPlayerSpawnInfo().gameType()); }
            case ClientboundSetHealthPacket p -> { me.setHealth(p.getHealth()); me.getFoodData().setFoodLevel(p.getFood()); me.getFoodData().setSaturation(p.getSaturation()); }
            case ClientboundSetExperiencePacket p -> me.setExperienceValues(p.getExperienceProgress(), p.getTotalExperience(), p.getExperienceLevel());
            case ClientboundUpdateMobEffectPacket p -> { if (p.getEntityId() == self) me.forceAddEffect(new MobEffectInstance(p.getEffect(), p.getEffectDurationTicks(), p.getEffectAmplifier(), p.isEffectAmbient(), p.isEffectVisible(), p.effectShowsIcon()), null); }
            case ClientboundRemoveMobEffectPacket p -> { if (p.entityId() == self) me.getActiveEffectsMap().remove(p.effect()); }
            case ClientboundSetEntityDataPacket p -> { if (p.id() == self) me.getEntityData().assignValues(p.packedItems()); }
            case ClientboundUpdateAttributesPacket p -> { if (p.getEntityId() == self) for (var s : p.getValues()) { var a = me.getAttributes().getInstance(s.attribute()); if (a != null) { a.setBaseValue(s.base()); a.removeModifiers(); s.modifiers().forEach(a::addTransientModifier); } } }
            case ClientboundBossEventPacket p -> gui.getBossOverlay().update(p);
            case ClientboundSetTitleTextPacket p -> gui.setTitle(p.text());
            case ClientboundSetSubtitleTextPacket p -> gui.setSubtitle(p.text());
            case ClientboundSetTitlesAnimationPacket p -> gui.setTimes(p.getFadeIn(), p.getStay(), p.getFadeOut());
            case ClientboundSetActionBarTextPacket p -> gui.setOverlayMessage(p.text(), false);
            case ClientboundSystemChatPacket p -> { if (p.overlay()) gui.setOverlayMessage(p.content(), false); else gui.getChat().addMessage(p.content()); }
            case ClientboundSetObjectivePacket p -> p.handle(client);
            case ClientboundSetDisplayObjectivePacket p -> p.handle(client);
            case ClientboundSetScorePacket p -> p.handle(client);
            case ClientboundResetScorePacket p -> p.handle(client);
            case ClientboundSetPlayerTeamPacket p -> p.handle(client);
            case ClientboundSetCarriedItemPacket p -> me.getInventory().selected = p.getSlot();
            case ClientboundContainerSetContentPacket p -> { var m = p.getContainerId() == 0 ? me.inventoryMenu : menu; if (m.containerId == p.getContainerId()) m.initializeContents(p.getStateId(), p.getItems(), p.getCarriedItem()); }
            case ClientboundContainerSetSlotPacket p -> { var m = p.getContainerId() == 0 ? me.inventoryMenu : menu; if (p.getContainerId() == -2) me.getInventory().setItem(p.getSlot(), p.getItem()); else if (m.containerId == p.getContainerId()) m.setItem(p.getSlot(), p.getStateId(), p.getItem()); }
            case ClientboundContainerSetDataPacket p -> { if (p.getContainerId() == menu.containerId) menu.setData(p.getId(), p.getValue()); }
            case ClientboundOpenScreenPacket p -> {
                me.containerMenu = menu = p.getType().create(p.getContainerId(), me.getInventory());
                Object make = Vanilla.call(net.minecraft.client.gui.screens.MenuScreens.class, null, "getConstructor", p.getType());
                for (var m : make.getClass().getMethods()) if (m.getName().equals("create") && m.getParameterCount() == 3) { m.setAccessible(true); screen = (Screen) m.invoke(make, menu, me.getInventory(), p.getTitle()); break; }
                screen.init(mc, W, H); // at once: what comes after changes an open screen
            }
            case ClientboundMerchantOffersPacket p -> { var m = (net.minecraft.world.inventory.MerchantMenu) menu; m.setOffers(p.getOffers()); m.setXp(p.getVillagerXp()); m.setMerchantLevel(p.getVillagerLevel()); m.setShowProgressBar(p.showProgress()); m.setCanRestock(p.canRestock()); }
            case ClientboundPlayerCombatKillPacket p -> { screen = new net.minecraft.client.gui.screens.DeathScreen(p.message(), false); screen.init(mc, W, H); }
            default -> { return false; }
            }
            return true;
        }
    }

    private static byte[] scene(String name, byte[] wire, Map<Integer, Integer> points) throws Exception {
        var mc = Vanilla.minecraft; var seat = new Seat(); var gui = seat.gui;
        var in = java.nio.ByteBuffer.wrap(wire).order(java.nio.ByteOrder.LITTLE_ENDIAN);
        if (name.equals("inventory_open")) { seat.screen = new InventoryScreen(seat.me); seat.screen.init(mc, W, H); } // opened by its key: the server never hears of it
        while (in.remaining() > 4) {
            int n = in.getInt();
            if (n <= 0 || n > in.remaining()) break;
            byte[] frame = new byte[n]; in.get(frame);
            ByteBuf b = Unpooled.wrappedBuffer(frame);
            net.minecraft.network.VarInt.read(b);
            if (!WORLD.contains((int) b.getUnsignedByte(b.readerIndex()))) seat.told(seat.codec.decode(b));
        }
        Screen screen = seat.screen;
        Vanilla.set(gui, Gui.class, "titleTime", 60); // between fading in and fading out
        // Hearts shake when few are left, and food when it runs low, by a clock the recording does not give: what moves with it says nothing.
        Glass window = null;
        for (int tick = 0; tick < 20; tick++) {
            Vanilla.set(gui, Gui.class, "tickCount", tick);
            var now = new Glass();
            var g = new GuiGraphics(mc, new RenderBuffers(1).bufferSource());
            // Not the crosshair: it is the world behind it, turned to its opposite colour.
            for (String part : new String[] { "renderHotbarAndDecorations", "renderExperienceLevel", "renderEffects", "renderTitle", "renderOverlayMessage", "renderScoreboardSidebar", "renderChat" }) Vanilla.call(Gui.class, gui, part, g, DeltaTracker.ONE);
            gui.getBossOverlay().render(g);
            g.flush(); paint(now);
            if (window == null) window = now;
            else for (int i = 0; i < now.solid.length; i++) if (!now.same(window, i)) window.solid[i] = 3;
        }
        if (screen != null) {
            for (int t = 0; t < 13; t++) screen.tick(); // the death screen's buttons wait 20, and the recording was made before that
            // The mouse stands in the middle, where opening a screen puts it. A villager's offers show from the second frame on.
            for (int frame = 0; frame < 2; frame++) {
                var g = new GuiGraphics(mc, new RenderBuffers(1).bufferSource());
                BufferUploader.KEPT.forEach(k -> ((MeshData) k[0]).close()); BufferUploader.KEPT.clear();
                screen.renderWithTooltip(g, W / 2, H / 2, 1f);
                g.flush();
            }
            paint(window);
        }
        for (int i = 0; i < window.solid.length; i++) if (window.solid[i] == 3) window.solid[i] = 0;
        byte[] own = new byte[W * H / 8];
        int n = 0, other = 0;
        for (int y = 0; y < H; y++) for (int x = 0; x < W; x++) {
            int at = 2 * y * 2 * W + 2 * x;
            int[] four = { at, at + 1, at + 2 * W, at + 2 * W + 1 };
            boolean solid = true, known = true;
            for (int i : four) { solid &= window.solid[i] != 0; known &= window.solid[i] == 1; }
            if (!solid) continue;
            // What the picture shows otherwise is left from before the scene, or was moving: a client given the same scene cannot know it.
            Integer shown = points.get(y * W + x);
            if (shown != null && known) {
                float off = 0;
                for (int d = 0; d < 3; d++) { float c = 0; for (int i : four) c += window.colour[3 * i + d] / 4; off += Math.abs(c - (shown >> 8 * d & 255)) / 3; }
                if (off > 0.14f * 255) { other++; continue; } // as near as the scorer asks of a point
            }
            own[(y * W + x) >> 3] |= (byte) (1 << (x & 7)); n++;
        }
        System.out.println("  " + name + ": " + n + " of " + W * H + " pixels are " + (screen == null ? "the HUD's" : "the HUD's or " + screen.getClass().getSimpleName() + "'s") + "; " + other + " sharp points show something else");
        return own;
    }
    // Entities, chunks and light: nothing drawn here comes from them, and they are most of what is sent.
    private static final Set<Integer> WORLD = Set.of(0x05, 0x09, 0x0e, 0x25, 0x27, 0x49);

    static void write(Path to) throws Exception {
        start();
        Path recordings = to.toAbsolutePath().normalize().getParent();
        var scenes = com.google.gson.JsonParser.parseString(java.nio.file.Files.readString(recordings.resolve("stock_1_21_1_truth.json"))).getAsJsonObject().getAsJsonObject("scenes");
        // The sharp points of each recorded picture, by where they are.
        Map<String, Map<Integer, Integer>> points = new HashMap<>();
        try (var z = new java.util.zip.GZIPInputStream(new ByteArrayInputStream(Base64.getDecoder().decode(java.nio.file.Files.readString(recordings.resolve("stock_1_21_1_fine.pack.gz.b64")).strip())))) {
            var in = java.nio.ByteBuffer.wrap(z.readAllBytes()).order(java.nio.ByteOrder.LITTLE_ENDIAN);
            for (int n = in.getInt(); n > 0; n--) {
                byte[] name = new byte[in.getShort()];
                int end = in.getInt() + name.length + in.position();
                in.get(name); in.getShort();
                var of = new HashMap<Integer, Integer>();
                while (in.position() < end) {
                    int cx = in.get() & 255, cy = in.get() & 255;
                    for (int k = in.get(); k > 0; k--) { int at = in.get(); of.put((cy * 8 + (at >> 4 & 7)) * W + cx * 8 + (at & 7), in.get() & 255 | (in.get() & 255) << 8 | (in.get() & 255) << 16); }
                }
                points.put(new String(name), of);
            }
        }
        var body = new ByteArrayOutputStream(); var o = new DataOutputStream(body);
        for (var s : scenes.entrySet()) {
            if (!s.getKey().matches(".*_screen|.*_ui|hud_.*|.*_hud|chest_open|crafting_table|inventory_open|villager_trading")) continue;
            String wire = java.nio.file.Files.readString(recordings.resolve(s.getValue().getAsJsonObject().getAsJsonObject("wire").get("file").getAsString())).strip();
            try (var z = new java.util.zip.GZIPInputStream(new ByteArrayInputStream(Base64.getDecoder().decode(wire)))) { byte[] own = scene(s.getKey(), z.readAllBytes(), points.get(s.getKey())); o.writeUTF(s.getKey()); o.write(own); }
        }
        AskEntities.write(to.resolve("screens.own.gz"), body);
    }
}
