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

/** Maps the server has shown, held in one hand and in both: the packets, the picture vanilla makes of them, and where that and every mark on it hang. */
final class Maps {
    record Case(String thing, String kind, ItemStack main, ItemStack off, float swing, float raised, float pitch, byte[] drawn) implements Steps.Drawn {
        public byte[] draw() throws Exception { return Maps.draw(this); }
        @Override public String toString() { return thing + " " + kind; }
    }
    static byte[] draw(Case c) throws Exception {
        var me = AskItems.me;
        me.setXRot(c.pitch); me.xRotO = me.xBob = me.xBobO = c.pitch;
        Vanilla.call(net.minecraft.client.Camera.class, Drawing.camera, "setRotation", Drawing.VIEW_YAW, c.pitch);
        return AskItems.hands(new AskItems.Held(c.thing, c.kind, c.main, c.off, 0, 0, c.swing, c.raised));
    }
    static final ByteArrayOutputStream packets = new ByteArrayOutputStream();
    static int sent;
    static void send(int id, List<net.minecraft.world.level.saveddata.maps.MapDecoration> marks, net.minecraft.world.level.saveddata.maps.MapItemSavedData.MapPatch patch) throws Exception {
        var packet = new net.minecraft.network.protocol.game.ClientboundMapItemDataPacket(new net.minecraft.world.level.saveddata.maps.MapId(id), (byte) (id % 5), id % 2 == 0, Optional.ofNullable(marks), Optional.ofNullable(patch));
        var b = new RegistryFriendlyByteBuf(Unpooled.buffer(), Stage.access);
        net.minecraft.network.protocol.game.ClientboundMapItemDataPacket.STREAM_CODEC.encode(b, packet);
        byte[] raw = ByteBufUtil.getBytes(b);
        var o = new DataOutputStream(packets); o.writeInt(raw.length); o.write(raw);
        Stage.connection.handleMapItemData(net.minecraft.network.protocol.game.ClientboundMapItemDataPacket.STREAM_CODEC.decode(b)); // as it arrives
        sent++;
    }
    static net.minecraft.world.level.saveddata.maps.MapItemSavedData.MapPatch patch(int x, int y, int wide, int high, java.util.function.IntBinaryOperator colour) {
        byte[] c = new byte[wide * high];
        for (int j = 0; j < high; j++) for (int i = 0; i < wide; i++) c[j * wide + i] = (byte) colour.applyAsInt(x + i, y + j);
        return new net.minecraft.world.level.saveddata.maps.MapItemSavedData.MapPatch(x, y, wide, high, c);
    }
    static net.minecraft.world.level.saveddata.maps.MapDecoration mark(int kind, int x, int y, int turn, String name) {
        return new net.minecraft.world.level.saveddata.maps.MapDecoration(BuiltInRegistries.MAP_DECORATION_TYPE.getHolder(kind).orElseThrow(), (byte) x, (byte) y, (byte) turn, Optional.ofNullable(name).map(net.minecraft.network.chat.Component::literal));
    }

    @SuppressWarnings("unchecked")
    public static void main(String[] args) throws Exception {
        AskItems.ready();
        AskItems.size = 8; // a letter on a map is a hundredth of a block
        var mc = Vanilla.minecraft;
        Class<?> MC = net.minecraft.client.Minecraft.class;
        Vanilla.set(mc, MC, "level", AskItems.stage);
        Vanilla.set(Stage.connection, net.minecraft.client.multiplayer.ClientCommonPacketListenerImpl.class, "minecraft", mc);
        var letters = new Screens.Textures();
        var fonts = Screens.fonts(letters, true);
        Vanilla.set(mc, MC, "font", new net.minecraft.client.gui.Font(fonts::get, false));
        Vanilla.atlas("map_decorations", "map_decorations", 0);
        ResourceLocation at = ResourceLocation.withDefaultNamespace("textures/atlas/map_decorations.png");
        var atlas = Vanilla.blank(net.minecraft.client.renderer.texture.TextureAtlas.class);
        Vanilla.set(atlas, net.minecraft.client.renderer.texture.TextureAtlas.class, "texturesByName", Vanilla.atlases.get(at));
        Vanilla.set(atlas, net.minecraft.client.renderer.texture.TextureAtlas.class, "missingSprite", Vanilla.missing.get(at));
        Vanilla.set(atlas, net.minecraft.client.renderer.texture.TextureAtlas.class, "location", at);
        var marks = Vanilla.blank(net.minecraft.client.resources.MapDecorationTextureManager.class);
        Vanilla.set(marks, net.minecraft.client.resources.TextureAtlasHolder.class, "textureAtlas", atlas);
        var maps = new net.minecraft.client.gui.MapRenderer(mc.getTextureManager(), marks);
        Vanilla.set(mc.gameRenderer, GameRenderer.class, "mapRenderer", maps);

        Map<Integer, String> things = new LinkedHashMap<>();
        java.util.function.IntBinaryOperator every = (x, y) -> y / 8 * 16 + x / 8, field = (x, y) -> 4 + (x / 5 + y / 7) % 4;
        things.put(1, "a map of every colour"); send(1, List.of(), patch(0, 0, 128, 128, every));
        things.put(2, "a map told in pieces"); send(2, List.of(), patch(0, 0, 128, 64, field)); send(2, null, patch(32, 40, 50, 17, (x, y) -> 50 + (x + y) % 4)); send(2, null, patch(127, 127, 1, 1, (x, y) -> 18));
        var all = new ArrayList<net.minecraft.world.level.saveddata.maps.MapDecoration>();
        for (int k = 0; k < BuiltInRegistries.MAP_DECORATION_TYPE.size(); k++) all.add(mark(k, k % 6 * 40 - 100, k / 6 * 40 - 100, k % 16, null));
        things.put(3, "a map with every mark"); send(3, all, patch(0, 0, 128, 128, field));
        things.put(4, "a map with named marks"); send(4, List.of(mark(10, -60, -60, 8, "Home"), mark(17, 60, -40, 8, "The lighthouse at the end of the world"), mark(24, 0, 50, 8, "i"), mark(25, 90, 90, 8, "50% (old)")), patch(0, 0, 128, 128, field));
        things.put(5, "a map whose marks moved"); send(5, List.of(mark(0, 0, 0, 0, null), mark(8, 30, 30, 8, null)), patch(0, 0, 128, 128, field)); send(5, List.of(mark(0, -128, 127, 11, null)), null);
        things.put(6, "a map with a mark and nothing more"); send(6, List.of(mark(6, 127, -128, 0, null)), null);
        things.put(7, "a map never shown");

        var cases = new ArrayList<Case>();
        ItemStack none = ItemStack.EMPTY, stone = AskItems.stack("stone");
        things.forEach((id, thing) -> {
            ItemStack map = AskItems.stack("filled_map"); map.set(DataComponents.MAP_ID, new net.minecraft.world.level.saveddata.maps.MapId(id));
            float level = Drawing.VIEW_PITCH;
            cases.add(new Case(thing, "in the main hand", map, none, 0, 1, level, null));
            cases.add(new Case(thing, "in the main hand beside stone", map, stone, 0, 1, level, null));
            cases.add(new Case(thing, "in the off hand", none, map, 0, 1, level, null));
            if (id != 1 && id != 7) return;
            for (float pitch : new float[] { -60, 0, 25, 40, 80 }) cases.add(new Case(thing, "looking " + (int) pitch + " down", map, none, 0, 1, pitch, null));
            for (float swing : new float[] { 0.2f, 0.5f, 0.8f }) { cases.add(new Case(thing, "swung", map, none, swing, 1, level, null)); cases.add(new Case(thing, "swung beside stone", map, stone, swing, 1, level, null)); }
            cases.add(new Case(thing, "half raised", map, none, 0, 0.5f, level, null)); cases.add(new Case(thing, "half raised beside stone", map, stone, 0, 0.5f, level, null));
        });

        var asked = new ByteArrayOutputStream(); var q = new DataOutputStream(asked);
        var body = new ByteArrayOutputStream(); var b = new DataOutputStream(body);
        var kept = new ArrayList<Case>();
        q.writeInt(sent); packets.writeTo(q); q.writeInt(cases.size());
        for (Case c : cases) {
            byte[] drawn = draw(c);
            for (ItemStack s : new ItemStack[] { c.main, c.off }) { byte[] w = AskItems.wire(s); q.writeShort(w.length); q.write(w); }
            for (float f : new float[] { c.swing, c.raised, c.pitch }) q.writeInt(Float.floatToIntBits(f));
            b.writeUTF(c.thing); b.writeUTF(c.kind); b.writeUTF("ItemInHandRenderer.renderMap"); b.write(drawn);
            kept.add(new Case(c.thing, c.kind, c.main, c.off, c.swing, c.raised, c.pitch, drawn));
        }
        // The pictures only this process has: each map as vanilla coloured it, and the letters of the names.
        var pictures = new TreeMap<String, com.mojang.blaze3d.platform.NativeImage>();
        var from = new HashMap<String, int[]>();
        for (Object m : ((Map<Integer, Object>) Vanilla.get(maps, net.minecraft.client.gui.MapRenderer.class, "maps")).values()) {
            var type = (net.minecraft.client.renderer.RenderType) Vanilla.get(m, m.getClass(), "renderType");
            var d = new Drawing(); d.getBuffer(type);
            pictures.put(d.buffers.get(0).texture, ((net.minecraft.client.renderer.texture.DynamicTexture) Vanilla.get(m, m.getClass(), "texture")).getPixels());
        }
        letters.all.forEach((l, t) -> { if (t instanceof Screens.Texture p && p.image != null && !p.white) { pictures.put(l.getPath(), p.image); from.put(l.getPath(), new int[] { p.left, p.top, p.wide, p.high }); } });
        var said = new ByteArrayOutputStream(); var o = new DataOutputStream(said);
        o.writeShort(pictures.size());
        for (var p : pictures.entrySet()) {
            var i = p.getValue(); int[] r = from.getOrDefault(p.getKey(), new int[] { 0, 0, i.getWidth(), i.getHeight() });
            o.writeUTF(p.getKey()); o.writeShort(r[2]); o.writeShort(r[3]);
            for (int y = 0; y < r[3]; y++) for (int x = 0; x < r[2]; x++) o.writeInt(Integer.reverseBytes(i.getPixelRGBA(r[0] + x, r[1] + y)));
        }
        o.writeInt(cases.size()); body.writeTo(o); AskItems.words(o);
        Path to = Path.of(args[0]);
        AskEntities.write(to.resolve("maps.asked.gz"), asked); AskEntities.write(to.resolve("maps.said.gz"), said);
        Steps.write(to.resolve("maps.how.gz"), kept);
        System.out.println("maps " + cases.size() + ", pictures " + pictures.size() + ", raw " + said.size());
    }
}
