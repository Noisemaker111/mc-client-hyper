import com.mojang.blaze3d.systems.RenderSystem;
import com.mojang.blaze3d.vertex.*;
import java.io.*;
import java.nio.file.*;
import java.util.*;
import net.minecraft.client.renderer.*;
import net.minecraft.client.renderer.block.BlockRenderDispatcher;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.world.level.block.*;
import net.minecraft.world.level.block.state.BlockState;

/** What vanilla lays over the world: the lines about the block that is looked at, the cracks in one being broken, and the walls of the world's border. */
final class AskOverlays {
    /** Keeps where each corner is and where in its picture. */
    static final class Corners implements VertexConsumer {
        final List<float[]> all = new ArrayList<>();
        @Override public VertexConsumer addVertex(float x, float y, float z) { all.add(new float[] { x, y, z, 0, 0 }); return this; }
        @Override public VertexConsumer setUv(float u, float v) { float[] last = all.get(all.size() - 1); last[3] = u; last[4] = v; return this; }
        @Override public VertexConsumer setColor(int r, int g, int b, int a) { return this; }
        @Override public VertexConsumer setUv1(int u, int v) { return this; }
        @Override public VertexConsumer setUv2(int u, int v) { return this; }
        @Override public VertexConsumer setNormal(float x, float y, float z) { return this; }
    }
    static Stage stage;
    static LevelRenderer renderer;
    /** So many ways one block may look are asked; most have fewer. */
    static final int EACH = 12;

    static List<float[]> lines(BlockState s) {
        stage.block = s;
        var out = new Corners();
        Vanilla.call(LevelRenderer.class, renderer, "renderHitOutline", new PoseStack(), out, Vanilla.minecraft.player, 8.0, 65.0, 8.0, Stage.AT, s);
        return out.all;
    }
    static List<float[]> cracks(BlockRenderDispatcher draw, BlockState s) {
        stage.block = s;
        var out = new Corners(); var pose = new PoseStack();
        draw.renderBreakingTexture(s, Stage.AT, stage, pose, new SheetedDecalTextureGenerator(out, pose.last(), 1));
        return out.all;
    }
    static void write(DataOutputStream o, List<float[]> corners, int numbers) throws IOException {
        o.writeShort(corners.size()); for (float[] c : corners) for (int i = 0; i < numbers; i++) o.writeFloat(c[i]);
    }

    public static void main(String[] args) throws Exception {
        Vanilla.start();
        stage = Stage.start();
        var mc = Vanilla.minecraft; Class<?> game = net.minecraft.client.Minecraft.class;
        Vanilla.set(Stage.connection, net.minecraft.client.multiplayer.ClientPacketListener.class, "localGameProfile", new com.mojang.authlib.GameProfile(new UUID(0, 1), "Someone"));
        Vanilla.set(mc, game, "player", new Heard.Hearer(stage));
        Vanilla.set(null, RenderSystem.class, "renderThread", Thread.currentThread());
        Tesselator.init();
        renderer = Vanilla.blank(LevelRenderer.class);
        Vanilla.set(renderer, LevelRenderer.class, "minecraft", mc); Vanilla.set(renderer, LevelRenderer.class, "level", stage);
        var draw = new BlockRenderDispatcher(Vanilla.shaper, null, Vanilla.blockColors);
        var asks = new ByteArrayOutputStream(); var asked = new DataOutputStream(asks);
        var says = new ByteArrayOutputStream(); var said = new DataOutputStream(says);

        var shapes = new ArrayList<BlockState>(); var broken = new ArrayList<BlockState>();
        for (Block b : BuiltInRegistries.BLOCK) {
            var outlines = new HashSet<List<Float>>(); var looks = new HashSet<List<Float>>();
            for (BlockState s : b.getStateDefinition().getPossibleStates()) {
                if (s.isAir()) continue;
                var l = lines(s);
                if (!l.isEmpty() && outlines.size() < EACH && outlines.add(flat(l))) shapes.add(s); // what has no shape cannot be looked at
                if (s.getRenderShape() != RenderShape.MODEL || looks.size() >= EACH) continue;
                var c = cracks(draw, s);
                if (!c.isEmpty() && looks.add(flat(c))) broken.add(s);
            }
        }
        asked.writeInt(shapes.size()); said.writeInt(shapes.size());
        for (BlockState s : shapes) { asked.writeShort(Block.getId(s)); said.writeUTF(name(s)); said.writeUTF(told(s)); write(said, lines(s), 3); }
        asked.writeInt(broken.size()); said.writeInt(broken.size());
        for (BlockState s : broken) { asked.writeShort(Block.getId(s)); said.writeUTF(name(s)); said.writeUTF(told(s)); write(said, cracks(draw, s), 5); }

        // The border: how wide, where the eye is, how far it sees, whether it moves and which way, and at what moment.
        var view = Vanilla.blank(GameRenderer.class); Vanilla.set(mc, game, "gameRenderer", view);
        var camera = new net.minecraft.client.Camera(); Vanilla.set(camera, net.minecraft.client.Camera.class, "initialized", true);
        Object[][] borders = {
            { "beside its east wall", 0.5, 0.5, 21.0, 9.0, 65.0, 0.5, 12, 0, 0L }, { "in a corner", 100.0, -40.0, 60.0, 128.0, 70.3, -12.0, 12, 0, 0L }, { "outside it", 0.0, 0.0, 16.0, 20.0, 64.0, 3.0, 12, 0, 0L },
            { "far from its walls", 0.0, 0.0, 300.0, 0.0, 64.0, 0.0, 12, 0, 0L }, { "too far to see", 0.0, 0.0, 3000.0, 0.0, 64.0, 0.0, 12, 0, 0L }, { "a little of it seen", 0.0, 0.0, 200.0, 60.0, 64.0, 10.0, 4, 0, 0L },
            { "a second later", 0.5, 0.5, 21.0, 9.0, 65.0, 0.5, 12, 0, 1000L }, { "growing", 0.5, 0.5, 21.0, 9.0, 65.0, 0.5, 12, 1, 500L }, { "shrinking", 0.5, 0.5, 21.0, 9.0, 65.0, 0.5, 12, -1, 500L },
            { "of no whole width", 3.3, -7.7, 25.5, 5.0, 100.9, 0.0, 8, 0, 2999L }, { "wide, beside its north wall", 0.0, 0.0, 50000.0, 12.0, 64.0, -24995.0, 12, 0, 0L } };
        asked.writeInt(borders.length); said.writeInt(borders.length);
        for (Object[] b : borders) {
            double x = (Double) b[1], z = (Double) b[2], wide = (Double) b[3]; var eye = new net.minecraft.world.phys.Vec3((Double) b[4], (Double) b[5], (Double) b[6]); int chunks = (Integer) b[7], goes = (Integer) b[8]; long now = (Long) b[9];
            var border = stage.getWorldBorder();
            net.minecraft.Util.timeSource = () -> now * 1_000_000;
            border.setCenter(x, z); if (goes == 0) border.setSize(wide); else border.lerpSizeBetween(wide, wide + goes * 10, 100_000);
            Vanilla.set(camera, net.minecraft.client.Camera.class, "position", eye);
            Vanilla.set(mc.options.renderDistance(), net.minecraft.client.OptionInstance.class, "value", chunks); Vanilla.set(mc.options, net.minecraft.client.Options.class, "serverRenderDistance", 0);
            Vanilla.UNSAFE.putFloat(view, Vanilla.UNSAFE.objectFieldOffset(Vanilla.field(GameRenderer.class, "renderDistance")), chunks * 16);
            BufferUploader.KEPT.clear();
            Vanilla.call(LevelRenderer.class, renderer, "renderWorldBorder", camera);
            for (double d : new double[] { border.getMinX(), border.getMinZ(), border.getMaxX(), border.getMaxZ(), eye.x, eye.y, eye.z }) asked.writeDouble(d);
            asked.writeByte(chunks); asked.writeByte(goes); asked.writeInt((int) now);
            said.writeUTF((String) b[0]);
            var corners = new ArrayList<float[]>(); float[] colour = { 0, 0, 0, 0 };
            for (Object[] kept : BufferUploader.KEPT) {
                colour = (float[]) kept[2]; var mesh = (MeshData) kept[0]; var bytes = mesh.vertexBuffer();
                if (mesh.drawState().format() != DefaultVertexFormat.POSITION_TEX) throw new IllegalStateException("the border is drawn otherwise");
                for (int i = 0; i < mesh.drawState().vertexCount(); i++) corners.add(new float[] { bytes.getFloat(i * 20), bytes.getFloat(i * 20 + 4), bytes.getFloat(i * 20 + 8), bytes.getFloat(i * 20 + 12), bytes.getFloat(i * 20 + 16) });
            }
            for (float f : colour) said.writeFloat(f);
            write(said, corners, 5);
            System.out.println("border " + b[0] + ": " + corners.size() / 4 + " pieces, " + Arrays.toString(colour));
        }
        AskEntities.write(Path.of(args[0], "overlays.asked.gz"), asks); AskEntities.write(Path.of(args[0], "overlays.said.gz"), says);
        System.out.println("outlines " + shapes.size() + ", cracks " + broken.size() + ", borders " + borders.length + ", raw " + says.size());
        System.exit(0);
    }
    static List<Float> flat(List<float[]> all) { var out = new ArrayList<Float>(); for (float[] c : all) for (float f : c) out.add(f); return out; }
    static String name(BlockState s) { return BuiltInRegistries.BLOCK.getKey(s.getBlock()).getPath(); }
    static String told(BlockState s) { return s.toString().replaceAll("Block\\{minecraft:[a-z_0-9]+\\}", ""); }
}
