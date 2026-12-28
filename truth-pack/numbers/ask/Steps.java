import com.mojang.blaze3d.vertex.PoseStack;
import java.io.*;
import java.util.*;
import net.minecraft.client.model.geom.EntityModelSet;
import net.minecraft.client.model.geom.ModelLayerLocation;
import net.minecraft.client.model.geom.ModelPart;
import net.minecraft.client.model.geom.PartPose;
import org.joml.Matrix4f;
import org.joml.Quaternionf;

/** A pose stack that writes down every move, turn and scale put on it, and the vanilla function that did: how each quad got where it is. */
final class Steps extends PoseStack {
    static final int MOVE = 0, TURN = 1, SCALE = 2, MATRIX = 3, PART = 4;
    record Step(int before, int type, float[] by, String name) {}

    /** The one being drawn with; null when nobody asks how. */
    static Steps now;
    final List<Step> steps = new ArrayList<>();
    private final ArrayDeque<Integer> saved = new ArrayDeque<>();
    int at = -1;
    private boolean inside; // within a step already written down

    /** Which part of which model a ModelPart is: it does not know itself. */
    static final Map<ModelPart, String> PARTS = new IdentityHashMap<>();
    static final class Models extends EntityModelSet {
        @Override public ModelPart bakeLayer(ModelLayerLocation l) {
            ModelPart root = super.bakeLayer(l);
            String layer = l.getModel().getPath() + (l.getLayer().equals("main") ? "" : "#" + l.getLayer());
            name(root, layer, "");
            return root;
        }
        private static void name(ModelPart p, String layer, String path) {
            PARTS.put(p, (path.isEmpty() ? "root" : path) + " of " + layer);
            for (var c : ((Map<String, ModelPart>) Vanilla.get(p, ModelPart.class, "children")).entrySet()) name(c.getValue(), layer, path.isEmpty() ? c.getKey() : path + "/" + c.getKey());
        }
    }

    // The walker that also shows a frame's locals: the first of translateAndRotate's is the part.
    private static final StackWalker WALK;
    private static final java.lang.reflect.Method LOCALS;
    static {
        try {
            Class<?> live = Class.forName("java.lang.LiveStackFrame");
            var get = live.getDeclaredMethod("getStackWalker"); get.setAccessible(true);
            WALK = (StackWalker) get.invoke(null);
            LOCALS = live.getDeclaredMethod("getLocals"); LOCALS.setAccessible(true);
        } catch (ReflectiveOperationException e) { throw new IllegalStateException(e); }
    }

    private void step(int type, float... by) {
        StackWalker.StackFrame f = WALK.walk(s -> s.filter(x -> !x.getClassName().equals("Steps") && !x.getClassName().endsWith(".PoseStack")).findFirst()).orElseThrow();
        if (f.getClassName().equals(ModelPart.class.getName())) {
            if (type != MOVE) return; // its turn and its scale are in the part's own step
            ModelPart p;
            try { p = (ModelPart) ((Object[]) LOCALS.invoke(f))[0]; } catch (ReflectiveOperationException e) { throw new IllegalStateException(e); }
            PartPose i = p.getInitialPose();
            boolean still = p.x == i.x && p.y == i.y && p.z == i.z && p.xRot == i.xRot && p.yRot == i.yRot && p.zRot == i.zRot;
            add(PART, new float[] { p.x, p.y, p.z, p.xRot, p.yRot, p.zRot, p.xScale, p.yScale, p.zScale }, PARTS.getOrDefault(p, "a part") + (still ? ", as its layer defines it" : ", posed"));
            return;
        }
        add(type, by, f.getClassName().replaceAll(".*\\.", "") + "." + f.getMethodName());
    }
    private void add(int type, float[] by, String name) { steps.add(new Step(at, type, by, name)); at = steps.size() - 1; }

    @Override public void translate(float x, float y, float z) { if (!inside) step(MOVE, x, y, z); super.translate(x, y, z); }
    @Override public void scale(float x, float y, float z) { step(SCALE, x, y, z); super.scale(x, y, z); }
    @Override public void mulPose(Quaternionf q) { step(TURN, q.x, q.y, q.z, q.w); super.mulPose(q); }
    @Override public void rotateAround(Quaternionf q, float x, float y, float z) {
        step(MATRIX, new Matrix4f().rotateAround(q, x, y, z).get(new float[16]));
        inside = true; try { super.rotateAround(q, x, y, z); } finally { inside = false; }
    }
    @Override public void mulPose(Matrix4f m) { step(MATRIX, m.get(new float[16])); super.mulPose(m); }
    @Override public void setIdentity() { at = -1; super.setIdentity(); }
    @Override public void pushPose() { if (saved != null) saved.push(at); super.pushPose(); }
    @Override public void popPose() { at = saved.pop(); super.popPose(); }

    /** Something drawn before that can be drawn again. */
    interface Drawn { byte[] draw() throws Exception; byte[] drawn(); }

    // Models are shared, and some poses are only ever added to: each case starts from the models as they were first made.
    private static final Map<ModelPart, float[]> FRESH = new IdentityHashMap<>();
    static void fresh() {
        for (ModelPart p : PARTS.keySet()) {
            float[] f = FRESH.get(p);
            if (f == null) { FRESH.put(p, new float[] { p.x, p.y, p.z, p.xRot, p.yRot, p.zRot, p.xScale, p.yScale, p.zScale, p.visible ? 1 : 0, p.skipDraw ? 1 : 0 }); continue; }
            p.x = f[0]; p.y = f[1]; p.z = f[2]; p.xRot = f[3]; p.yRot = f[4]; p.zRot = f[5]; p.xScale = f[6]; p.yScale = f[7]; p.zScale = f[8]; p.visible = f[9] == 1; p.skipDraw = f[10] == 1;
        }
    }

    private static boolean asking;
    private static List<Integer> under;
    static PoseStack stack() { fresh(); now = asking ? new Steps() : null; return asking ? now : new PoseStack(); }
    static byte[] quads(Drawing d) throws IOException { byte[] b = d.quads(); under = d.under; return b; }

    /** Draws every case once more to write down how: its steps, each after the one it was put on, then the step each quad was drawn under. */
    static void write(java.nio.file.Path to, List<? extends Drawn> cases) throws Exception {
        var body = new ByteArrayOutputStream(); var o = new DataOutputStream(body);
        var names = new LinkedHashMap<String, Integer>();
        asking = true;
        o.writeInt(cases.size());
        for (Drawn c : cases) {
            boolean same = Arrays.equals(c.draw(), c.drawn());
            if (!same) System.out.println("  draws something else when asked how: " + c);
            List<Step> steps = same ? now.steps : List.of();
            o.writeShort(steps.size());
            for (Step s : steps) {
                o.writeShort(s.before); o.writeByte(s.type); o.writeShort(names.computeIfAbsent(s.name, k -> names.size())); o.writeByte(s.by.length);
                for (float f : s.by) o.writeFloat(f);
            }
            o.writeInt(same ? under.size() : 0);
            if (same) for (int q : under) o.writeShort(q);
        }
        asking = false; now = null;
        o.writeShort(names.size());
        for (String n : names.keySet()) o.writeUTF(n);
        AskEntities.write(to, body);
    }
}
