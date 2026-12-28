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

/** What is done to the view before anything is drawn in it: the stride, a blow, how wide it is, how bright night vision is and how dark a boss makes the world. */
final class Shaken {
    static final Class<?> G = GameRenderer.class;
    static DataOutputStream q, o;
    static int cases;
    static void ask(int what, String thing, String kind, float[] asked, float... said) throws IOException {
        cases++;
        q.writeByte(what); q.writeShort(asked.length); for (float f : asked) q.writeInt(Float.floatToIntBits(f));
        o.writeUTF(thing); o.writeUTF(kind); o.writeShort(said.length); for (float f : said) o.writeFloat(f);
    }
    static void number(Object of, Class<?> in, String field, float to) { Vanilla.UNSAFE.putFloat(of, Vanilla.UNSAFE.objectFieldOffset(Vanilla.field(in, field)), to); }
    static float[] moved(String by, float part) throws Exception { var pose = new PoseStack(); Vanilla.call(G, Vanilla.minecraft.gameRenderer, by, pose, part); return pose.last().pose().get(new float[16]); }

    public static void main(String[] args) throws Exception {
        AskItems.ready();
        var mc = Vanilla.minecraft; Class<?> MC = net.minecraft.client.Minecraft.class;
        var me = AskItems.me; Stage stage = AskItems.stage;
        Vanilla.set(mc, MC, "cameraEntity", me);
        window();
        Vanilla.set(mc, MC, "gui", Vanilla.blank(net.minecraft.client.gui.Gui.class));
        var game = mc.gameRenderer;
        Vanilla.set(game, G, "minecraft", mc);
        var drops = Vanilla.blank(LevelRenderer.class); Vanilla.set(drops, LevelRenderer.class, "minecraft", mc); // asked for the splashes of rain, which there is none of
        Vanilla.set(mc, MC, "levelRenderer", drops);
        Vanilla.set(game, G, "itemInHandRenderer", AskItems.hands);
        Vanilla.set(game, G, "lightTexture", Vanilla.blank(Still.class));
        var camera = new net.minecraft.client.Camera();
        camera.setup(stage, me, false, false, 1f);
        Vanilla.set(game, G, "mainCamera", camera);
        var asked = new ByteArrayOutputStream(); q = new DataOutputStream(asked);
        var said = new ByteArrayOutputStream(); o = new DataOutputStream(said);
        Random r = new Random(5);

        // How far it has walked before and after the tick, how strongly it swings before and after, and how far between the two it is seen.
        for (int i = 0; i < 60; i++) {
            float far = i < 4 ? 0 : r.nextFloat() * (i % 3 == 0 ? 2000 : 6), on = far + (i % 5 == 0 ? 0 : r.nextFloat() * 0.2f), was = i % 7 == 0 ? 0 : r.nextFloat() * 0.1f, is = i % 11 == 0 ? 0 : r.nextFloat() * 0.1f, part = i % 4 / 4f;
            me.walkDistO = far; me.walkDist = on; me.oBob = was; me.bob = is;
            ask(0, "stride", "walked " + on + ", swinging " + is + ", " + part + " on", new float[] { far, on, was, is, part }, moved("bobView", part));
        }
        // A blow: ticks left of so many, from which side, with the tilt the options ask for, dead for so long.
        for (float strength : new float[] { 1, 0.5f, 0 }) for (float from : new float[] { 0, 90, -45, 170 }) for (int left : new int[] { 10, 9, 7, 4, 1, 0 }) for (float part : new float[] { 0, 0.5f }) {
            if (strength != 1 && (from != 90 || part != 0)) continue;
            me.hurtTime = left; me.hurtDuration = 10; number(me, Player.class, "hurtDir", from); me.setHealth(20); me.deathTime = 0;
            Vanilla.set(mc.options.damageTiltStrength(), net.minecraft.client.OptionInstance.class, "value", (double) strength);
            ask(1, "blow", left + " ticks left from " + (int) from + ", " + part + " on, tilt " + strength, new float[] { left - part, 10, from, strength, -1 }, moved("bobHurt", part));
        }
        Vanilla.set(mc.options.damageTiltStrength(), net.minecraft.client.OptionInstance.class, "value", 1.0);
        for (int dead : new int[] { 0, 1, 5, 12, 19, 20, 40 }) for (int left : new int[] { 0, 6 }) {
            me.hurtTime = left; me.hurtDuration = 10; number(me, Player.class, "hurtDir", 30); me.setHealth(0); me.deathTime = dead;
            ask(1, "blow", "dead for " + dead + " ticks, " + left + " ticks left", new float[] { left - 0.25f, 10, 30, 1, dead + 0.25f }, moved("bobHurt", 0.25f));
        }
        me.setHealth(20); me.deathTime = 0; me.hurtTime = 0;

        // How wide the view is: tick after tick of walking speed, flying, a bow drawn and a spyglass, then what the eye is in and how long it has been dead.
        record Eye(float speed, float walking, boolean flying, int drawn, boolean scoping) {}
        Eye walks = new Eye(0.1f, 0.1f, false, -1, false), runs = new Eye(0.13f, 0.1f, false, -1, false), flies = new Eye(0.1f, 0.1f, true, -1, false), scopes = new Eye(0.1f, 0.1f, false, -1, true);
        var views = new LinkedHashMap<String, Eye[]>();
        java.util.function.BiFunction<Eye, Integer, Eye[]> keep = (e, n) -> { var all = new Eye[n]; Arrays.fill(all, e); return all; };
        java.util.function.BinaryOperator<Eye[]> then = (a, b) -> java.util.stream.Stream.concat(Arrays.stream(a), Arrays.stream(b)).toArray(Eye[]::new);
        views.put("walking", keep.apply(walks, 6)); views.put("running", keep.apply(runs, 12)); views.put("running and stopping", then.apply(keep.apply(runs, 8), keep.apply(walks, 8)));
        views.put("flying", keep.apply(flies, 10)); views.put("flying fast", keep.apply(new Eye(0.13f, 0.1f, true, -1, false), 10));
        for (int level = 1; level <= 5; level++) { views.put("speed " + level, keep.apply(new Eye(0.1f * (1 + 0.2f * level), 0.1f, false, -1, false), 10)); views.put("slowness " + level, keep.apply(new Eye(0.1f * Math.max(0, 1 - 0.15f * level), 0.1f, false, -1, false), 10)); }
        views.put("faster than the view can widen", keep.apply(new Eye(1.5f, 0.1f, false, -1, false), 12)); views.put("with no walking speed", keep.apply(new Eye(0.1f, 0, false, -1, false), 4));
        var bow = new Eye[30]; for (int i = 0; i < bow.length; i++) bow[i] = new Eye(0.1f, 0.1f, false, i, false);
        views.put("drawing a bow", bow); views.put("drawing a bow and letting go", then.apply(Arrays.copyOf(bow, 15), keep.apply(walks, 8)));
        views.put("through a spyglass", keep.apply(scopes, 10)); views.put("through a spyglass and back", then.apply(keep.apply(scopes, 8), keep.apply(walks, 8)));
        float[][] ways = { { 70, 1, 0, -1, 1 }, { 70, 1, 0, -1, 0.5f }, { 30, 1, 0, -1, 1 }, { 110, 0.5f, 0, -1, 1 }, { 70, 0, 0, -1, 1 }, { 70, 1, 1, -1, 1 }, { 70, 1, 2, -1, 1 }, { 70, 0.4f, 1, -1, 1 }, { 70, 1, 0, 3, 1 }, { 70, 1, 0, 30, 1 } }; // the option, how much of it effects may change, what the eye is in, dead for, part
        for (var v : views.entrySet()) for (float[] w : ways) {
            if (w != ways[0] && w != ways[1] && !v.getKey().equals("running and stopping") && !v.getKey().equals("drawing a bow and letting go")) continue;
            number(game, G, "fov", 1); number(game, G, "oldFov", 1);
            Vanilla.set(mc.options.fov(), net.minecraft.client.OptionInstance.class, "value", (int) w[0]);
            Vanilla.set(mc.options.fovEffectScale(), net.minecraft.client.OptionInstance.class, "value", (double) w[1]);
            stage.everywhere = w[2] == 1 ? Blocks.WATER.defaultBlockState() : w[2] == 2 ? Blocks.LAVA.defaultBlockState() : Blocks.AIR.defaultBlockState();
            me.setHealth(w[3] < 0 ? 20 : 0); me.deathTime = Math.max(0, (int) w[3]);
            Eye[] eyes = v.getValue();
            float[] in = new float[5 + eyes.length * 5], out = new float[eyes.length];
            System.arraycopy(w, 0, in, 0, 5); if (w[3] >= 0) in[3] = w[3] + w[4];
            for (int i = 0; i < eyes.length; i++) {
                Eye e = eyes[i];
                me.getAttribute(net.minecraft.world.entity.ai.attributes.Attributes.MOVEMENT_SPEED).setBaseValue(e.speed);
                me.getAbilities().setWalkingSpeed(e.walking); me.getAbilities().flying = e.flying;
                me.stopUsingItem();
                if (e.drawn >= 0 || e.scoping) {
                    var s = new ItemStack(e.scoping ? Items.SPYGLASS : Items.BOW);
                    me.getInventory().selected = 0; me.getInventory().items.set(0, s); me.startUsingItem(net.minecraft.world.InteractionHand.MAIN_HAND);
                    Vanilla.set(me, LivingEntity.class, "useItemRemaining", s.getUseDuration(me) - Math.max(0, e.drawn));
                }
                Vanilla.call(G, game, "tickFov");
                out[i] = ((Double) Vanilla.call(G, game, "getFov", camera, w[4], true)).floatValue();
                float[] one = { e.speed, e.walking, e.flying ? 1 : 0, e.drawn, e.scoping ? 1 : 0 };
                System.arraycopy(one, 0, in, 5 + i * 5, 5);
            }
            ask(2, "width of the view", v.getKey() + ", option " + (int) w[0] + ", effects " + w[1] + (w[2] == 1 ? ", in water" : w[2] == 2 ? ", in lava" : "") + (w[3] >= 0 ? ", dead for " + (int) w[3] : "") + ", " + w[4] + " on", in, out);
        }
        me.setHealth(20); me.deathTime = 0; me.stopUsingItem(); stage.everywhere = Blocks.AIR.defaultBlockState();

        var night = net.minecraft.world.effect.MobEffects.NIGHT_VISION;
        for (int left : new int[] { -1, 1, 2, 3, 5, 8, 10, 13, 50, 99, 150, 199, 200, 201, 202, 3600 }) {
            me.removeAllEffects(); me.forceAddEffect(new net.minecraft.world.effect.MobEffectInstance(night, left), null);
            ask(3, "night vision", left + " ticks left", new float[] { left }, GameRenderer.getNightVisionScale(me, 0));
        }
        me.removeAllEffects();

        for (int[] span : new int[][] { { 5, 5 }, { 25, 30 }, { 25, 100 }, { 1, 90 } }) {
            var overlay = new net.minecraft.client.gui.components.BossHealthOverlay(mc);
            Vanilla.set(mc.gui, net.minecraft.client.gui.Gui.class, "bossOverlay", overlay);
            number(game, G, "darkenWorldAmount", 0); number(game, G, "darkenWorldAmountO", 0);
            var boss = new net.minecraft.server.level.ServerBossEvent(net.minecraft.network.chat.Component.literal("a wither"), net.minecraft.world.BossEvent.BossBarColor.PURPLE, net.minecraft.world.BossEvent.BossBarOverlay.PROGRESS); boss.setDarkenScreen(true);
            overlay.update(ClientboundBossEventPacket.createAddPacket(boss));
            float[] out = new float[span[0] + span[1]];
            for (int i = 0; i < out.length; i++) {
                if (i == span[0]) overlay.update(ClientboundBossEventPacket.createRemovePacket(boss.getId()));
                game.tick();
                out[i] = game.getDarkenWorldAmount(1);
            }
            ask(4, "a boss's darkness", span[0] + " ticks near it and " + span[1] + " after", new float[] { span[0], span[1] }, out);
        }

        var first = new ByteArrayOutputStream(); new DataOutputStream(first).writeInt(cases); asked.writeTo(first);
        var second = new ByteArrayOutputStream(); new DataOutputStream(second).writeInt(cases); said.writeTo(second);
        AskEntities.write(Path.of(args[0]).resolve("camera.asked.gz"), first); AskEntities.write(Path.of(args[0]).resolve("camera.said.gz"), second);
        System.out.println("views " + cases + ", raw " + second.size());
        System.exit(0);
    }
    /** As large as `Camera.from_angles` is told: how near the eye the picture lies depends on its shape. */
    static void window() {
        var window = Vanilla.blank(com.mojang.blaze3d.platform.Window.class);
        for (String f : new String[] { "width", "framebufferWidth" }) Vanilla.set(window, com.mojang.blaze3d.platform.Window.class, f, 1280);
        for (String f : new String[] { "height", "framebufferHeight" }) Vanilla.set(window, com.mojang.blaze3d.platform.Window.class, f, 720);
        Vanilla.set(Vanilla.minecraft, net.minecraft.client.Minecraft.class, "window", window);
    }
    static final class Still extends LightTexture { Still() { super(null, null); } @Override public void tick() {} }
}
