import com.mojang.blaze3d.systems.RenderSystem;
import java.io.*;
import java.nio.file.Path;
import java.util.*;
import net.minecraft.client.CloudStatus;
import net.minecraft.client.multiplayer.ClientLevel;
import net.minecraft.client.player.LocalPlayer;
import net.minecraft.client.renderer.*;
import net.minecraft.client.renderer.texture.DynamicTexture;
import net.minecraft.core.*;
import net.minecraft.core.registries.Registries;
import net.minecraft.world.effect.*;
import net.minecraft.world.entity.*;
import net.minecraft.world.level.biome.*;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.dimension.*;
import net.minecraft.world.phys.Vec3;

/** What an End portal and a gateway show: windows on a sky that stays put on the screen. Which sides there are, and with which shader, pictures and clock. */
final class Portals {
    public static void main(String[] args) throws Exception {
        Vanilla.start();
        com.mojang.blaze3d.systems.RenderSystem.initRenderThread();
        var level = Stage.start();
        level.around = new HashMap<>();
        var mc = net.minecraft.client.Minecraft.getInstance();
        // The two shaders by name, and every texture by its number: a card would hold them.
        var shaders = new IdentityHashMap<Object, String>();
        for (String[] s : new String[][] { { "rendertypeEndPortalShader", "rendertype_end_portal" }, { "rendertypeEndGatewayShader", "rendertype_end_gateway" } }) {
            var shader = Vanilla.blank(net.minecraft.client.renderer.ShaderInstance.class);
            Vanilla.set(null, net.minecraft.client.renderer.GameRenderer.class, s[0], shader);
            shaders.put(shader, s[1]);
        }
        final class Numbered extends net.minecraft.client.renderer.texture.AbstractTexture {
            Numbered(int n) { id = n; }
            @Override public void load(net.minecraft.server.packs.resources.ResourceManager r) {}
            boolean smooth() { return blur || mipmap; }
        }
        var known = (Map<net.minecraft.resources.ResourceLocation, Object>) Vanilla.get(mc.getTextureManager(), net.minecraft.client.renderer.texture.TextureManager.class, "byPath");
        var places = new ArrayList<net.minecraft.resources.ResourceLocation>(); var textures = new ArrayList<Numbered>();
        for (var l : List.of(net.minecraft.client.renderer.blockentity.TheEndPortalRenderer.END_SKY_LOCATION, net.minecraft.client.renderer.blockentity.TheEndPortalRenderer.END_PORTAL_LOCATION)) {
            var t = new Numbered(100 + places.size()); places.add(l); textures.add(t); known.put(l, t);
        }

        var asks = new ByteArrayOutputStream(); var asked = new DataOutputStream(asks);
        var says = new ByteArrayOutputStream(); var said = new DataOutputStream(says);
        var air = Blocks.AIR.defaultBlockState();
        var stone = Blocks.STONE.defaultBlockState();
        var beside = new LinkedHashMap<String, BlockState>();
        beside.put("nothing", air); beside.put("stone", stone); beside.put("glass", Blocks.GLASS.defaultBlockState()); beside.put("bedrock", Blocks.BEDROCK.defaultBlockState());
        beside.put("a lower slab", Blocks.STONE_SLAB.defaultBlockState()); beside.put("an upper slab", Blocks.STONE_SLAB.defaultBlockState().setValue(net.minecraft.world.level.block.SlabBlock.TYPE, net.minecraft.world.level.block.state.properties.SlabType.TOP));
        beside.put("stairs", Blocks.STONE_STAIRS.defaultBlockState()); beside.put("leaves", Blocks.OAK_LEAVES.defaultBlockState()); beside.put("water", Blocks.WATER.defaultBlockState()); beside.put("snow", Blocks.SNOW.defaultBlockState());
        long[] times = { 0, 1, 777, 12_000, 23_999, 24_000, 1_234_567, 98_765_432_100L };
        float[] partials = { 0, 0.5f, 0.25f, 0.9f };
        float[][] views = { { 8.5f, 68, 4.5f, 0, 40 }, { 8.5f, 62.5f, 12, 180, -35 }, { 3, 66, 8, -90, 5 }, { 13, 65.2f, 13, 135, 0 }, { 8.4f, 66.4f, 8.6f, 77, 80 } };
        int cases = 0;
        for (boolean gateway : new boolean[] { false, true }) {
            var state = (gateway ? Blocks.END_GATEWAY : Blocks.END_PORTAL).defaultBlockState();
            var block = gateway ? new net.minecraft.world.level.block.entity.TheEndGatewayBlockEntity(Stage.AT, state) : new net.minecraft.world.level.block.entity.TheEndPortalBlockEntity(Stage.AT, state);
            block.setLevel(level);
            net.minecraft.client.renderer.blockentity.BlockEntityRenderer renderer = gateway ? new net.minecraft.client.renderer.blockentity.TheEndGatewayRenderer(null) : new net.minecraft.client.renderer.blockentity.TheEndPortalRenderer<>(null);
            var asking = new ArrayList<Object[]>();
            for (int t = 0; t < times.length; t++) for (int v = 0; v < views.length; v++) asking.add(new Object[] { "nothing", times[t], partials[(t + v) % partials.length], v });
            for (String b : beside.keySet()) asking.add(new Object[] { b, 5_000L, 0.5f, 0 });
            for (Object[] a : asking) {
                long time = (Long) a[1]; float partial = (Float) a[2]; float[] view = views[(Integer) a[3]];
                level.around.clear(); level.around.put(Stage.AT, state);
                asked.writeByte(gateway ? 1 : 0); asked.writeLong(time); asked.writeFloat(partial);
                for (float f : view) asked.writeFloat(f);
                asked.writeShort(net.minecraft.world.level.block.Block.getId(beside.get(a[0])));
                for (var d : net.minecraft.core.Direction.values()) level.around.put(Stage.AT.relative(d), beside.get(a[0]));
                said.writeUTF((gateway ? "end_gateway" : "end_portal") + " beside " + a[0] + ", tick " + time + " and " + partial + ", from " + view[0] + " " + view[1] + " " + view[2]);
                com.mojang.blaze3d.systems.RenderSystem.setShaderGameTime(time, partial);
                var shown = new String[1];
                var corners = new ArrayList<float[]>();
                renderer.render(block, partial, new com.mojang.blaze3d.vertex.PoseStack(), (net.minecraft.client.renderer.MultiBufferSource) type -> {
                    // A gateway's beam is asked with the block entities.
                    boolean window = type == net.minecraft.client.renderer.RenderType.endPortal() || type == net.minecraft.client.renderer.RenderType.endGateway();
                    if (window) {
                        type.setupRenderState();
                        shown[0] = shaders.get(com.mojang.blaze3d.systems.RenderSystem.getShader());
                    }
                    return new com.mojang.blaze3d.vertex.VertexConsumer() {
                        public com.mojang.blaze3d.vertex.VertexConsumer addVertex(float x, float y, float z) { if (window) corners.add(new float[] { x, y, z }); return this; }
                        public com.mojang.blaze3d.vertex.VertexConsumer setColor(int r, int g, int b, int c) { return this; }
                        public com.mojang.blaze3d.vertex.VertexConsumer setUv(float u, float v) { return this; }
                        public com.mojang.blaze3d.vertex.VertexConsumer setUv1(int u, int v) { return this; }
                        public com.mojang.blaze3d.vertex.VertexConsumer setUv2(int u, int v) { return this; }
                        public com.mojang.blaze3d.vertex.VertexConsumer setNormal(float x, float y, float z) { return this; }
                    };
                }, 0xF000F0, 0);
                said.writeUTF(shown[0]); said.writeFloat(com.mojang.blaze3d.systems.RenderSystem.getShaderGameTime());
                for (int i = 0; i < 2; i++) {
                    int n = com.mojang.blaze3d.systems.RenderSystem.getShaderTexture(i) - 100;
                    said.writeUTF(places.get(n).getPath()); said.writeByte(textures.get(n).smooth() ? 1 : 0);
                }
                said.writeInt(corners.size() / 4);
                for (float[] c : corners) for (float f : c) said.writeFloat(f);
                cases++;
            }
        }
        var qs = new ByteArrayOutputStream(); new DataOutputStream(qs).writeInt(cases); asks.writeTo(qs);
        var ss = new ByteArrayOutputStream(); new DataOutputStream(ss).writeInt(cases); says.writeTo(ss);
        AskEntities.write(Path.of(args[0], "portals.asked.gz"), qs); AskEntities.write(Path.of(args[0], "portals.said.gz"), ss);
        System.out.println("portals: " + cases + " moments");
    }
}
