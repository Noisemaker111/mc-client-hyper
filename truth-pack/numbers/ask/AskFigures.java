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

/** The few entities that need more than their own packets to be drawn: writing in the air, lightning, and a fishing line with whoever holds it. */
final class Figures {
    static final int ANGLER = 78;
    /** `me`: the viewer holds the rod. `seed`: how a bolt forks. */
    static final class Figure extends AskEntities.Case {
        long seed; boolean me, off; float fov = 70, swing, yaw = Drawing.VIEW_YAW, pitch = Drawing.VIEW_PITCH; float[] line = {};
        Figure(EntityType<?> type, String kind) { super(type, kind); }
        /** A hook would fly on: only whoever threw it moves. */
        @Override int ticked() { return type == EntityType.FISHING_BOBBER ? ANGLER : AskEntities.ID; }
        @Override public byte[] draw() throws Exception {
            Stage stage = AskEntities.stage;
            stage.clear();
            var mine = AskItems.me;
            if (me) {
                Vanilla.set(mine, Entity.class, "removalReason", null); // it is out of the level between two questions
                stage.addEntity(mine);
                mine.setPos(Stage.X, Stage.Y, Stage.Z); mine.setOldPosAndRot(); mine.attackAnim = mine.oAttackAnim = swing;
                mine.getInventory().selected = 0; mine.getInventory().items.set(0, off ? ItemStack.EMPTY : new ItemStack(Items.FISHING_ROD)); mine.getInventory().offhand.set(0, off ? new ItemStack(Items.FISHING_ROD) : ItemStack.EMPTY);
            }
            Vanilla.set(Vanilla.minecraft.options.fov(), net.minecraft.client.OptionInstance.class, "value", (int) fov);
            Vanilla.call(net.minecraft.client.Camera.class, Drawing.camera, "setRotation", yaw, pitch);
            play();
            Drawing d = new Drawing();
            PoseStack pose = Steps.stack();
            for (int id : new int[] { ANGLER, AskEntities.ID }) {
                Entity e = stage.getEntity(id);
                if (e instanceof LightningBolt b) b.seed = seed;
                if (e != null) show(e, pose, d);
            }
            for (var b : d.buffers) if (b.mode == VertexFormat.Mode.LINE_STRIP) {
                line = new float[b.at.size() * 3];
                for (int i = 0; i < b.at.size(); i++) System.arraycopy(b.at.get(i), 0, line, i * 3, 3);
            }
            return Steps.quads(d);
        }
    }
    static final List<Figure> kept = new ArrayList<>();
    static void keep(Figure f) throws Exception {
        f.drawn = f.draw();
        if (!Arrays.equals(f.drawn, f.draw())) throw new IllegalStateException(f + " is drawn differently each time");
        kept.add(f);
    }

    @SuppressWarnings("unchecked")
    static <T> void set(Entity e, Class<?> of, String field, T to) { e.getEntityData().set((EntityDataAccessor<T>) Vanilla.get(null, of, field), to); }
    static final Class<?> WORDS = Display.TextDisplay.class;
    static net.minecraft.network.chat.MutableComponent say(String s) { return net.minecraft.network.chat.Component.literal(s); }

    static Figure text(String kind, net.minecraft.network.chat.Component words, Consumer<Entity> change) {
        Entity e = AskEntities.server(EntityType.TEXT_DISPLAY);
        set(e, WORDS, "DATA_TEXT_ID", words);
        change.accept(e);
        Figure f = new Figure(EntityType.TEXT_DISPLAY, kind);
        AskEntities.pair(f, e, List.of());
        return f;
    }
    /** Something about it changes once it is seen, in so many ticks, and is looked at between. */
    static Figure changing(String kind, net.minecraft.network.chat.Component words, Consumer<Entity> before, Consumer<Entity> after, int over, int at) {
        Entity e = AskEntities.server(EntityType.TEXT_DISPLAY);
        set(e, WORDS, "DATA_TEXT_ID", words); before.accept(e);
        Figure f = new Figure(EntityType.TEXT_DISPLAY, kind);
        AskEntities.pair(f, e, List.of());
        f.tick(3);
        e.getEntityData().packDirty();
        set(e, Display.class, "DATA_TRANSFORMATION_INTERPOLATION_DURATION_ID", over);
        e.getEntityData().set((EntityDataAccessor<Integer>) Vanilla.get(null, Display.class, "DATA_TRANSFORMATION_INTERPOLATION_START_DELTA_TICKS_ID"), 0, true);
        after.accept(e);
        f.send(new ClientboundSetEntityDataPacket(AskEntities.ID, e.getEntityData().packDirty()));
        f.tick(at);
        return f;
    }

    static void texts() throws Exception {
        var hello = say("Hello, world");
        var several = say("The first line\nthe second, which is longer\n\nand the last");
        var tale = say("Once upon a time a creeper walked into a village and nobody knew what it was looking for until the next morning came.");
        var asked = new ArrayList<Figure>();
        Consumer<Entity> plain = e -> {};
        asked.add(text("standing", hello, plain));
        asked.add(text("several lines", several, plain));
        asked.add(text("too long for one line", tale, plain));
        asked.add(text("one word longer than a line", say("w".repeat(70)), plain));
        asked.add(text("a letter", say("i"), plain));
        asked.add(text("nothing", say(""), plain));
        asked.add(text("letters of other alphabets", say("Caf\u00e9 \u00fcber \u2603 \u0416"), plain));
        for (int w : new int[] { 1, 40, 80, 120, 1000 }) asked.add(text("lines " + w + " wide", tale, e -> set(e, WORDS, "DATA_LINE_WIDTH_ID", w)));
        for (int flags = 1; flags < 32; flags++) { int f = flags; asked.add(text("style " + ((f & 1) != 0 ? "shadow " : "") + ((f & 2) != 0 ? "see-through " : "") + ((f & 4) != 0 ? "default background " : "") + ((f & 8) != 0 ? "left " : "") + ((f & 16) != 0 ? "right " : ""), several, e -> set(e, WORDS, "DATA_STYLE_FLAGS_ID", (byte) f))); }
        for (int o : new int[] { 0, 3, 4, 26, 27, 100, 127, 128, 200, 254 }) asked.add(text("opacity " + o, hello, e -> set(e, WORDS, "DATA_TEXT_OPACITY_ID", (byte) o)));
        for (int c : new int[] { 0, 0xff000000, 0x80ff0000, 0xff33cc66, 0x01ffffff, 0x1a0000ff, 0x00ffffff }) asked.add(text("background " + Integer.toHexString(c), hello, e -> set(e, WORDS, "DATA_BACKGROUND_COLOR_ID", c)));
        for (int b = 0; b < 4; b++) for (float[] at : new float[][] { { 0, 0 }, { 75, 0 }, { -140, 40 }, { 200, -70 } }) { int k = b; asked.add(text("facing " + Display.BillboardConstraints.values()[b].getSerializedName() + ", turned " + (int) at[0] + " " + (int) at[1], several, e -> { set(e, Display.class, "DATA_BILLBOARD_RENDER_CONSTRAINTS_ID", (byte) k); e.setYRot(at[0]); e.setXRot(at[1]); })); }
        var q = new org.joml.Quaternionf().rotationXYZ(0.4f, 0.9f, -0.3f); var r = new org.joml.Quaternionf().rotationXYZ(-0.2f, 0.1f, 1.1f);
        asked.add(text("moved", hello, e -> set(e, Display.class, "DATA_TRANSLATION_ID", new org.joml.Vector3f(0.5f, 1.5f, -1f))));
        asked.add(text("scaled", hello, e -> set(e, Display.class, "DATA_SCALE_ID", new org.joml.Vector3f(2f, 3f, 0.5f))));
        asked.add(text("mirrored", hello, e -> set(e, Display.class, "DATA_SCALE_ID", new org.joml.Vector3f(-1f, 1f, 1f))));
        asked.add(text("turned one way", hello, e -> set(e, Display.class, "DATA_LEFT_ROTATION_ID", q)));
        asked.add(text("turned the other way", hello, e -> set(e, Display.class, "DATA_RIGHT_ROTATION_ID", r)));
        asked.add(text("moved, scaled and turned", several, e -> { set(e, Display.class, "DATA_TRANSLATION_ID", new org.joml.Vector3f(0.5f, 1.5f, -1f)); set(e, Display.class, "DATA_SCALE_ID", new org.joml.Vector3f(2f, 3f, 0.5f)); set(e, Display.class, "DATA_LEFT_ROTATION_ID", q); set(e, Display.class, "DATA_RIGHT_ROTATION_ID", r); set(e, Display.class, "DATA_BILLBOARD_RENDER_CONSTRAINTS_ID", (byte) 3); }));
        for (int[] l : new int[][] { { 15, 15 }, { 0, 0 }, { 7, 3 } }) asked.add(text("lit " + l[0] + " " + l[1], hello, e -> set(e, Display.class, "DATA_BRIGHTNESS_OVERRIDE_ID", new net.minecraft.util.Brightness(l[0], l[1]).pack())));
        asked.add(text("coloured", say("red ").withColor(0xff5555).append(say("green ").withStyle(net.minecraft.ChatFormatting.GREEN)).append(say("orange").withColor(0xff8800)), plain));
        for (var how : List.of(net.minecraft.ChatFormatting.BOLD, net.minecraft.ChatFormatting.ITALIC, net.minecraft.ChatFormatting.UNDERLINE, net.minecraft.ChatFormatting.STRIKETHROUGH)) asked.add(text("written " + how.getName(), say("Styled").withStyle(how), plain));
        asked.add(text("written bold in a shadow", say("Styled").withStyle(net.minecraft.ChatFormatting.BOLD, net.minecraft.ChatFormatting.AQUA), e -> set(e, WORDS, "DATA_STYLE_FLAGS_ID", (byte) 1)));
        asked.add(text("a translated name", net.minecraft.network.chat.Component.translatable("block.minecraft.stone"), plain));
        for (Figure f : asked) f.tick(1);
        Consumer<Entity> large = e -> set(e, Display.class, "DATA_SCALE_ID", new org.joml.Vector3f(3f, 3f, 3f)), faint = e -> set(e, WORDS, "DATA_TEXT_OPACITY_ID", (byte) 60), red = e -> set(e, WORDS, "DATA_BACKGROUND_COLOR_ID", 0xc0ff0000);
        for (int at : new int[] { 1, 4, 10, 14 }) {
            asked.add(changing("growing, " + at + " ticks in", hello, plain, large, 10, at));
            asked.add(changing("fading, " + at + " ticks in", hello, plain, faint, 10, at));
            asked.add(changing("reddening, " + at + " ticks in", hello, plain, red, 10, at));
        }
        asked.add(changing("grown at once", hello, plain, large, 0, 1));
        for (Figure f : asked) keep(f);
    }

    static void bolts() throws Exception {
        for (long seed : new long[] { 0, 1, 42, -7, 0x5deece66dL, 123456789012345L, Long.MIN_VALUE }) {
            Figure f = new Figure(EntityType.LIGHTNING_BOLT, "forked by " + seed);
            AskEntities.pair(f, AskEntities.server(EntityType.LIGHTNING_BOLT), List.of());
            f.seed = seed;
            keep(f);
        }
    }

    static void lines() throws Exception {
        double[][] places = { { 3, 1.2, 4 }, { -6, -2.5, 1.5 }, { 0.5, 0.2, -9 }, { -12, 7, -14 } };
        for (double[] at : places) for (int k = 0; k < 7; k++) {
            if (k > 0 && at != places[0]) continue;
            Player who = new RemotePlayer(AskEntities.stage, new GameProfile(AskEntities.WHO, "Someone"));
            who.setId(ANGLER); who.setUUID(AskEntities.WHO);
            float turned = k == 1 ? 140 : k == 2 ? -65 : 30;
            who.absMoveTo(Stage.X, Stage.Y, Stage.Z, turned, 15f); who.setYHeadRot(turned); who.setYBodyRot(turned);
            if (k == 3) { who.setShiftKeyDown(true); who.setPose(Pose.CROUCHING); }
            if (k == 4) who.setMainArm(HumanoidArm.LEFT);
            String kind = "thrown to " + at[0] + " " + at[1] + " " + at[2] + new String[] { "", ", its angler turned about", ", its angler turned aside", ", its angler crouching", ", by a left hand", ", from the other hand", ", its angler swinging" }[k];
            Figure f = new Figure(EntityType.FISHING_BOBBER, kind);
            f.send(AskEntities.playerInfo(who));
            new ServerEntity(null, who, 3, false, p -> {}).sendPairingData(null, p -> { if (!(p instanceof ClientboundUpdateAttributesPacket)) f.send(p); });
            f.send(new ClientboundSetEquipmentPacket(ANGLER, List.of(Pair.of(k == 5 ? EquipmentSlot.OFFHAND : EquipmentSlot.MAINHAND, new ItemStack(Items.FISHING_ROD)))));
            hook(f, who, at);
            if (k == 6) { f.send(new ClientboundAnimatePacket(who, 0)); f.tick(2); }
            keep(f);
        }
        for (float fov : new float[] { 30, 70, 110 }) for (float[] way : new float[][] { { 20, 10 }, { -130, 60 }, { 95, -45 } }) mine("fov " + (int) fov + " looking " + (int) way[0] + " " + (int) way[1], fov, way, 0, false);
        for (float swing : new float[] { 0.1f, 0.4f, 0.8f }) mine("swung " + swing, 70, new float[] { 20, 10 }, swing, false);
        mine("from the other hand", 70, new float[] { 20, 10 }, 0, true);
    }
    static void mine(String kind, float fov, float[] way, float swing, boolean off) throws Exception {
        Figure f = new Figure(EntityType.FISHING_BOBBER, "one's own, " + kind);
        f.me = true; f.fov = fov; f.yaw = way[0]; f.pitch = way[1]; f.swing = swing; f.off = off;
        hook(f, AskItems.me, new double[] { 3, 1.2, 4 });
        keep(f);
    }
    static void hook(Figure f, Player who, double[] at) {
        var h = AskEntities.server(EntityType.FISHING_BOBBER);
        h.setUUID(new UUID(0, ANGLER));
        h.setPos(Stage.X + at[0], Stage.Y + at[1], Stage.Z + at[2]);
        ((net.minecraft.world.entity.projectile.FishingHook) h).setOwner(who);
        new ServerEntity(null, h, 3, false, p -> {}).sendPairingData(null, f::send);
        who.fishing = null;
    }

    @SuppressWarnings("unchecked")
    public static void main(String[] args) throws Exception {
        AskItems.ready();
        AskEntities.stage = AskItems.stage;
        AskEntities.codec = (net.minecraft.network.codec.StreamCodec) GameProtocols.CLIENTBOUND_TEMPLATE.bind(RegistryFriendlyByteBuf.decorator(Stage.access)).codec();
        var mc = Vanilla.minecraft;
        var letters = new Screens.Textures();
        var fonts = Screens.fonts(letters, true);
        var font = new net.minecraft.client.gui.Font(fonts::get, false);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "font", font);
        Vanilla.set(Drawing.entities.getRenderer(AskEntities.server(EntityType.TEXT_DISPLAY)), Class.forName("net.minecraft.client.renderer.entity.DisplayRenderer$TextDisplayRenderer"), "font", font);
        var window = Vanilla.blank(com.mojang.blaze3d.platform.Window.class);
        for (String f : new String[] { "width", "framebufferWidth" }) Vanilla.set(window, com.mojang.blaze3d.platform.Window.class, f, 1280);
        for (String f : new String[] { "height", "framebufferHeight" }) Vanilla.set(window, com.mojang.blaze3d.platform.Window.class, f, 720);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "window", window);
        texts(); bolts(); lines();

        var asked = new ByteArrayOutputStream(); var q = new DataOutputStream(asked);
        var said = new ByteArrayOutputStream(); var o = new DataOutputStream(said);
        o.writeInt(kept.size());
        for (Figure f : kept) { o.writeByte(f.line.length / 3); for (float v : f.line) o.writeFloat(v); }
        var pictures = new TreeMap<String, Screens.Texture>();
        letters.all.forEach((l, t) -> { if (t instanceof Screens.Texture p && p.image != null && !p.white) pictures.put(l.getPath(), p); });
        o.writeShort(pictures.size());
        for (var p : pictures.entrySet()) {
            var i = p.getValue();
            o.writeUTF(p.getKey()); o.writeShort(i.wide); o.writeShort(i.high);
            for (int y = 0; y < i.high; y++) for (int x = 0; x < i.wide; x++) o.writeInt(Integer.reverseBytes(i.image.getPixelRGBA(i.left + x, i.top + y)));
        }
        q.writeByte(Stage.SKY); q.writeByte(Stage.BLOCK);
        q.writeInt(kept.size()); o.writeInt(kept.size());
        for (Figure f : kept) {
            q.writeInt(Float.floatToIntBits(f.yaw)); q.writeInt(Float.floatToIntBits(f.pitch)); q.writeInt(Float.floatToIntBits(f.fov)); q.writeInt(Float.floatToIntBits(f.swing));
            q.writeByte(f.me ? f.off ? 2 : 1 : 0); q.writeInt((int) (f.seed >>> 32)); q.writeInt((int) f.seed);
            q.writeShort(f.steps.size());
            for (Object s : f.steps) if (s instanceof byte[] raw) { q.writeByte(0); q.writeInt(raw.length); q.write(raw); } else { q.writeByte(1); q.writeInt((Integer) s); }
            o.writeUTF(f.type.toShortString()); o.writeUTF(f.kind); o.writeUTF(Drawing.entities.getRenderer(AskEntities.server(f.type)).getClass().getSimpleName());
            o.write(f.drawn);
        }
        o.writeShort(Drawing.words.size());
        for (String w : Drawing.words.keySet()) o.writeUTF(w);
        Path to = Path.of(args[0]);
        AskEntities.write(to.resolve("figures.asked.gz"), asked); AskEntities.write(to.resolve("figures.said.gz"), said);
        Steps.write(to.resolve("figures.how.gz"), kept);
        System.out.println("figures " + kept.size() + ", with a line " + kept.stream().filter(f -> f.line.length > 0).count() + ", raw " + said.size());
        System.exit(0);
    }
}
