import io.netty.buffer.Unpooled;
import java.io.*;
import java.nio.file.*;
import java.util.*;
import java.util.zip.GZIPOutputStream;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.RegistryAccess;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.network.ProtocolInfo;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.game.*;
import net.minecraft.resources.ResourceLocation;
import net.minecraft.world.InteractionHand;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.inventory.ClickType;
import net.minecraft.world.inventory.RecipeBookType;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.phys.BlockHitResult;
import net.minecraft.world.phys.Vec3;

/** The bytes the client says each thing to the server with: every packet built by vanilla's own class from values put
 *  to it, and written by the protocol's own codec. The values go along as words, for the client to say the same. */
public class AskSends {
    static ProtocolInfo<ServerGamePacketListener> play;
    static RegistryAccess access;
    static int cases;
    static final ByteArrayOutputStream askedBytes = new ByteArrayOutputStream(), saidBytes = new ByteArrayOutputStream();
    static final DataOutputStream asked = new DataOutputStream(askedBytes), said = new DataOutputStream(saidBytes);

    static final int[][] CELLS = { { 0, 0, 0 }, { 12, 64, -7 }, { -30000, -60, 29999 }, { 1, 319, -1 } };
    static final int[] NUMBERS = { 0, 1, 127, 128, 40000, 2000000 };
    static final float[][] LOOKS = { { 0f, 0f }, { 90f, 45f }, { -137.5f, -89.9f } };
    static final String[] WORDS = { "", "a", "say hello world", "Stone §a of the North", "日本語 ✓" };

    public static void main(String[] args) throws Exception {
        Vanilla.start();
        Stage.start();
        access = (RegistryAccess) Vanilla.get(Stage.connection, net.minecraft.client.multiplayer.ClientPacketListener.class, "registryAccess");
        play = GameProtocols.SERVERBOUND_TEMPLATE.bind(RegistryFriendlyByteBuf.decorator(access));

        // Moving: which of the four packets, and what stands in it.
        double[][] places = { { 0, 0, 0 }, { 12.5, 64.25, -7.25 }, { -3000.5, -60, 2999.75 } };
        for (double[] at : places) for (boolean ground : new boolean[] { false, true }) {
            say("play/move_player_pos", new ServerboundMovePlayerPacket.Pos(at[0], at[1], at[2], ground), (float) at[0], (float) at[1], (float) at[2], 0f, 0f, ground);
            for (float[] look : LOOKS) {
                say("play/move_player_rot", new ServerboundMovePlayerPacket.Rot(look[0], look[1], ground), 0f, 0f, 0f, look[0], look[1], ground);
                var vehicle = new net.minecraft.world.entity.vehicle.Boat((net.minecraft.world.level.Level) Vanilla.get(Stage.connection, net.minecraft.client.multiplayer.ClientPacketListener.class, "level"), at[0], at[1], at[2]);
                vehicle.setYRot(look[0]);
                vehicle.setXRot(look[1]);
                say("play/move_vehicle", new ServerboundMoveVehiclePacket(vehicle), (float) at[0], (float) at[1], (float) at[2], look[0], look[1]);
            }
            say("play/move_player_status_only", new ServerboundMovePlayerPacket.StatusOnly(ground), 0f, 0f, 0f, 0f, 0f, ground);
        }
        for (boolean flying : new boolean[] { false, true }) {
            var can = new net.minecraft.world.entity.player.Abilities();
            can.flying = flying;
            say("play/player_abilities", new ServerboundPlayerAbilitiesPacket(can), flying);
        }
        for (float[] push : new float[][] { { 0, 0 }, { 1, -1 }, { -0.3f, 0.98f } }) for (boolean jumps : new boolean[] { false, true }) for (boolean sneaks : new boolean[] { false, true })
            say("play/player_input", new ServerboundPlayerInputPacket(push[0], push[1], jumps, sneaks), push[0], push[1], jumps, sneaks);

        for (String w : WORDS) if (!w.isEmpty()) say("play/chat_command", new ServerboundChatCommandPacket(w), w);
        say("play/client_command", new ServerboundClientCommandPacket(ServerboundClientCommandPacket.Action.PERFORM_RESPAWN), "respawn");
        say("play/client_command", new ServerboundClientCommandPacket(ServerboundClientCommandPacket.Action.REQUEST_STATS), "stats");
        for (int n : NUMBERS) for (String w : new String[] { "/g", "/give @p st" }) say("play/command_suggestion", new ServerboundCommandSuggestionPacket(n, w), n, w);
        for (int w : new int[] { 1, 7, 100 }) for (int b : new int[] { 0, 2, 19 }) say("play/container_button_click", new ServerboundContainerButtonClickPacket(w, b), w, b);
        for (int w : new int[] { 0, 1, 100 }) say("play/container_close", new ServerboundContainerClosePacket(w), w);
        for (int slot : new int[] { 0, 8 }) for (String title : new String[] { null, "My Book" }) {
            List<String> pages = slot == 0 ? List.of("one") : List.of("one", "", WORDS[3]);
            var say = new ArrayList<Object>(List.of(slot, title == null ? 0 : 1, title == null ? "" : title));
            say.addAll(pages);
            say("play/edit_book", new ServerboundEditBookPacket(slot, pages, Optional.ofNullable(title)), say.toArray());
        }
        for (boolean l : new boolean[] { false, true }) for (boolean r : new boolean[] { false, true }) say("play/paddle_boat", new ServerboundPaddleBoatPacket(l, r), l, r);
        for (int slot : new int[] { 0, 9, 35 }) say("play/pick_item", new ServerboundPickItemPacket(slot), slot);
        for (RecipeBookType type : RecipeBookType.values()) for (boolean open : new boolean[] { false, true }) for (boolean only : new boolean[] { false, true })
            say("play/recipe_book_change_settings", new ServerboundRecipeBookChangeSettingsPacket(type, open, only), type.ordinal(), open, only);
        for (String w : WORDS) say("play/rename_item", new ServerboundRenameItemPacket(w), w);
        for (int n : new int[] { 0, 1, 6, 130 }) say("play/select_trade", new ServerboundSelectTradePacket(n), n);
        var effects = BuiltInRegistries.MOB_EFFECT;
        for (String[] pair : new String[][] { { "speed", "" }, { "haste", "regeneration" }, { "", "" }, { "strength", "strength" } })
            say("play/set_beacon", new ServerboundSetBeaconPacket(effect(pair[0]), effect(pair[1])), effect(pair[0]).map(e -> effects.getId(e.value())).orElse(-1), effect(pair[1]).map(e -> effects.getId(e.value())).orElse(-1));
        for (int slot = 0; slot < 9; slot += 4) say("play/set_carried_item", new ServerboundSetCarriedItemPacket(slot), slot);
        for (int slot : new int[] { -1, 5, 36, 45 }) for (String[] stack : new String[][] { { "stone", "1" }, { "diamond_sword", "1" }, { "egg", "16" }, { "air", "0" } }) {
            var item = BuiltInRegistries.ITEM.get(ResourceLocation.withDefaultNamespace(stack[0]));
            int count = Integer.parseInt(stack[1]);
            say("play/set_creative_mode_slot", new ServerboundSetCreativeModeSlotPacket(slot, new ItemStack(item, count)), slot, BuiltInRegistries.ITEM.getId(item), count);
        }
        for (int[] c : CELLS) for (boolean front : new boolean[] { false, true })
            say("play/sign_update", new ServerboundSignUpdatePacket(new BlockPos(c[0], c[1], c[2]), front, "one", "", WORDS[3], WORDS[4]), c[0], c[1], c[2], front, "one", "", WORDS[3], WORDS[4]);
        for (int hand = 0; hand < 2; hand++) for (int seq : new int[] { 1, 300 }) for (float[] look : LOOKS)
            say("play/use_item", new ServerboundUseItemPacket(InteractionHand.values()[hand], seq, look[0], look[1]), hand, seq, look[0], look[1]);
        for (int hand = 0; hand < 2; hand++) for (Direction face : Direction.values()) {
            int[] c = CELLS[face.ordinal() % CELLS.length];
            int seq = 1 + face.ordinal() * 100;
            var hit = new BlockHitResult(new Vec3(c[0] + 0.25, c[1] + 0.5, c[2] + 0.75), face, new BlockPos(c[0], c[1], c[2]), false);
            say("play/use_item_on", new ServerboundUseItemOnPacket(InteractionHand.values()[hand], hit, seq), hand, c[0], c[1], c[2], face.get3DDataValue(), 0.25f, 0.5f, 0.75f, seq);
        }
        for (int[] c : CELLS) for (Direction face : new Direction[] { Direction.DOWN, Direction.UP, Direction.EAST }) {
            var at = new BlockPos(c[0], c[1], c[2]);
            var actions = ServerboundPlayerActionPacket.Action.values();
            for (var action : new ServerboundPlayerActionPacket.Action[] { actions[0], actions[1], actions[2] })
                {
                    // Vanilla numbers what it predicts: letting go of a block half dug goes without one.
                    int seq = action == actions[1] ? 0 : 5;
                    say("play/player_action", new ServerboundPlayerActionPacket(action, at, face, seq), action.ordinal(), c[0], c[1], c[2], face.get3DDataValue(), seq);
                }
        }
        // Dropping, swapping hands and letting go of a use name no block.
        for (var action : ServerboundPlayerActionPacket.Action.values()) if (action.ordinal() > 2)
            say("play/player_action", new ServerboundPlayerActionPacket(action, BlockPos.ZERO, Direction.DOWN), action.ordinal(), 0, 0, 0, 0, 0);
        var entity = new net.minecraft.world.entity.item.ItemEntity(net.minecraft.world.entity.EntityType.ITEM, (net.minecraft.world.level.Level) Vanilla.get(Stage.connection, net.minecraft.client.multiplayer.ClientPacketListener.class, "level"));
        for (int id : NUMBERS) {
            entity.setId(id);
            for (var action : ServerboundPlayerCommandPacket.Action.values())
                if (action != ServerboundPlayerCommandPacket.Action.START_RIDING_JUMP) say("play/player_command", new ServerboundPlayerCommandPacket(entity, action), id, action.ordinal());
            for (boolean sneaks : new boolean[] { false, true }) {
                say("play/interact", ServerboundInteractPacket.createAttackPacket(entity, sneaks), id, "attack", sneaks);
                say("play/interact", ServerboundInteractPacket.createInteractionPacket(entity, sneaks, InteractionHand.MAIN_HAND), id, "use", sneaks);
            }
        }
        for (int hand = 0; hand < 2; hand++) say("play/swing", new ServerboundSwingPacket(InteractionHand.values()[hand]), hand);

        for (String id : new String[] { "stone", "oak_planks", "diamond_pickaxe" }) for (boolean all : new boolean[] { false, true }) for (int w : new int[] { 1, 7 })
            say("play/place_recipe", new ServerboundPlaceRecipePacket(w, new net.minecraft.world.item.crafting.RecipeHolder<net.minecraft.world.item.crafting.Recipe<?>>(ResourceLocation.withDefaultNamespace(id), null), all), w, "minecraft:" + id, all);

        // What the client says when the server takes it back to be configured.
        say("play/configuration_acknowledged", ServerboundConfigurationAcknowledgedPacket.INSTANCE);
        // How the client is set.
        for (String[] s : new String[][] { { "en_us", "12", "0", "1", "127", "1", "1" }, { "de_de", "2", "1", "0", "0", "0", "0" }, { "ja_jp", "32", "2", "1", "85", "1", "0" }, { "en_us", "8", "0", "0", "42", "0", "1" } })
            say("play/client_information", new net.minecraft.network.protocol.common.ServerboundClientInformationPacket(new net.minecraft.server.level.ClientInformation(s[0], Integer.parseInt(s[1]),
                net.minecraft.world.entity.player.ChatVisiblity.byId(Integer.parseInt(s[2])), s[3].equals("1"), Integer.parseInt(s[4]), net.minecraft.world.entity.HumanoidArm.values()[Integer.parseInt(s[5])], false, s[6].equals("1"))), (Object[]) s);
        gameMode();

        // Looking at a server from the list, over the status protocol's own codec.
        var status = net.minecraft.network.protocol.status.StatusProtocols.SERVERBOUND;
        said("status/status_request", encode(status, net.minecraft.network.protocol.status.ServerboundStatusRequestPacket.INSTANCE));
        // What an operator's command screen sends, for a block and for a minecart.
        for (int[] c : CELLS) for (var mode : net.minecraft.world.level.block.entity.CommandBlockEntity.Mode.values()) for (int flags = 0; flags < 8; flags += 3) for (String command : new String[] { "", "say hello world" })
            say("play/set_command_block", new ServerboundSetCommandBlockPacket(new BlockPos(c[0], c[1], c[2]), command, mode, (flags & 1) != 0, (flags & 2) != 0, (flags & 4) != 0), c[0], c[1], c[2], command, mode.ordinal(), flags);
        for (int id : NUMBERS) for (boolean tracks : new boolean[] { false, true }) for (String command : WORDS) {
            var buf = new net.minecraft.network.FriendlyByteBuf(Unpooled.buffer());
            buf.writeVarInt(id);
            buf.writeUtf(command);
            buf.writeBoolean(tracks);
            var make = ServerboundSetCommandMinecartPacket.class.getDeclaredConstructor(net.minecraft.network.FriendlyByteBuf.class);
            make.setAccessible(true);
            say("play/set_command_minecart", make.newInstance(buf), id, tracks, command);
        }
        // What the structure and jigsaw screens send.
        var sb = net.minecraft.world.level.block.entity.StructureBlockEntity.UpdateType.values();
        var modes = net.minecraft.world.level.block.state.properties.StructureMode.values();
        for (int i = 0; i < 48; i++) {
            int[] c = CELLS[i % CELLS.length];
            int update = i % sb.length, mode = i / 4 % modes.length, mirror = i % 3, turn = i / 3 % 4, flags = i % 8;
            String name = WORDS[i % WORDS.length], data = WORDS[(i + 2) % WORDS.length];
            int[] at = { i % 97 - 48, 48 - i % 49, -(i % 7), i % 49, (i * 5) % 49, 48 - i % 49 };
            float integrity = (i % 5) / 4f;
            long seed = new long[] { 0, 1, -1, 987654321012345678L, Long.MIN_VALUE }[i % 5];
            say("play/set_structure_block", new ServerboundSetStructureBlockPacket(new BlockPos(c[0], c[1], c[2]), sb[update], modes[mode], name, new BlockPos(at[0], at[1], at[2]), new net.minecraft.core.Vec3i(at[3], at[4], at[5]),
                net.minecraft.world.level.block.Mirror.values()[mirror], net.minecraft.world.level.block.Rotation.values()[turn], data, (flags & 1) != 0, (flags & 2) != 0, (flags & 4) != 0, integrity, seed),
                c[0], c[1], c[2], update, mode, name, at[0], at[1], at[2], at[3], at[4], at[5], mirror, turn, data, Float.toString(integrity), Long.toString(seed), flags);
        }
        for (int[] c : CELLS) for (int i = 0; i < 6; i++) {
            var joint = net.minecraft.world.level.block.entity.JigsawBlockEntity.JointType.values()[i % 2];
            String name = new String[] { "minecraft:empty", "hut:door", "minecraft:village/plains/streets" }[i % 3], last = WORDS[i % WORDS.length];
            int first = NUMBERS[i], then = NUMBERS[5 - i];
            say("play/set_jigsaw_block", new ServerboundSetJigsawBlockPacket(new BlockPos(c[0], c[1], c[2]), ResourceLocation.parse(name), ResourceLocation.parse("minecraft:bottom"), ResourceLocation.parse("minecraft:empty"), last, joint, first, then),
                c[0], c[1], c[2], name, "minecraft:bottom", "minecraft:empty", last, i % 2, first, then);
        }
        for (int[] c : CELLS) for (int levels : new int[] { 0, 7, 20 }) for (boolean keep : new boolean[] { false, true })
            say("play/jigsaw_generate", new ServerboundJigsawGeneratePacket(new BlockPos(c[0], c[1], c[2]), levels, keep), c[0], c[1], c[2], levels, keep);
        for (long stamp : new long[] { 0, 1, 987654321L, -1 })
            said("status/ping_request", encode(status, new net.minecraft.network.protocol.ping.ServerboundPingRequestPacket(stamp)), Long.toString(stamp));

        // Configuration C2S packets.
        var config = net.minecraft.network.protocol.configuration.ConfigurationProtocols.SERVERBOUND;
        said("configuration/finish_configuration", encode(config, net.minecraft.network.protocol.configuration.ServerboundFinishConfigurationPacket.INSTANCE));
        for (long[] pair : new long[][] { { 0x0102030405060708L, 0x1112131415161718L }, { -1L, 42L } }) {
            var uuid = new UUID(pair[0], pair[1]);
            said("configuration/resource_pack", encode(config, new net.minecraft.network.protocol.common.ServerboundResourcePackPacket(uuid, net.minecraft.network.protocol.common.ServerboundResourcePackPacket.Action.DECLINED)), Long.toString(pair[0]), Long.toString(pair[1]));
            say("play/resource_pack", new net.minecraft.network.protocol.common.ServerboundResourcePackPacket(uuid, net.minecraft.network.protocol.common.ServerboundResourcePackPacket.Action.DECLINED), Long.toString(pair[0]), Long.toString(pair[1]));
            say("play/teleport_to_entity", new ServerboundTeleportToEntityPacket(uuid), Long.toString(pair[0]), Long.toString(pair[1]));
        }

        // Extended Play C2S packets.
        for (var diff : net.minecraft.world.Difficulty.values())
            say("play/change_difficulty", new ServerboundChangeDifficultyPacket(diff), diff.getId());
        for (int off : new int[] { 0, 1, 20, 128 })
            say("play/chat_ack", new ServerboundChatAckPacket(off), off);
        for (String cmd : new String[] { "say hi", "msg Steve hello" })
            say("play/chat_command_signed", new ServerboundChatCommandSignedPacket(cmd, java.time.Instant.ofEpochMilli(1700000000000L), 123456789L, net.minecraft.commands.arguments.ArgumentSignatures.EMPTY, new net.minecraft.network.chat.LastSeenMessages.Update(0, new BitSet(20))), cmd, "1700000000000", "123456789");
        {
            var kpg = java.security.KeyPairGenerator.getInstance("RSA");
            kpg.initialize(1024, new java.security.SecureRandom(new byte[] { 1, 2, 3, 4 }));
            var pubKey = kpg.generateKeyPair().getPublic();
            byte[] keyBytes = pubKey.getEncoded();
            byte[] sigBytes = new byte[] { 0x1a, 0x2b, 0x3c, 0x4d, 0x5e, 0x6f };
            var uuid = new UUID(0x1122334455667788L, 0x99aabbccddeeff00L);
            var data = new net.minecraft.network.chat.RemoteChatSession.Data(uuid, new net.minecraft.world.entity.player.ProfilePublicKey.Data(java.time.Instant.ofEpochMilli(1800000000000L), pubKey, sigBytes));
            say("play/chat_session_update", new ServerboundChatSessionUpdatePacket(data), Long.toString(uuid.getMostSignificantBits()), Long.toString(uuid.getLeastSignificantBits()), "1800000000000", HexFormat.of().formatHex(keyBytes), HexFormat.of().formatHex(sigBytes));
        }
        for (String brand : new String[] { "vanilla", "hyper-mc" })
            say("play/custom_payload", new net.minecraft.network.protocol.common.ServerboundCustomPayloadPacket(new net.minecraft.network.protocol.common.custom.BrandPayload(brand)), brand);
        say("play/debug_sample_subscription", new ServerboundDebugSampleSubscriptionPacket(net.minecraft.util.debugchart.RemoteDebugSampleType.TICK_TIME), 0);
        for (int tx : new int[] { 0, 7, 1024 }) for (int[] c : CELLS)
            say("play/block_entity_tag_query", new ServerboundBlockEntityTagQueryPacket(tx, new BlockPos(c[0], c[1], c[2])), tx, c[0], c[1], c[2]);
        for (int tx : new int[] { 0, 7, 1024 }) for (int eid : new int[] { 1, 99 })
            say("play/entity_tag_query", new ServerboundEntityTagQueryPacket(tx, eid), tx, eid);
        for (boolean locked : new boolean[] { false, true })
            say("play/lock_difficulty", new ServerboundLockDifficultyPacket(locked), locked);
        for (long stamp : new long[] { 0, 42, 987654321L, -1 })
            say("play/ping_request", new net.minecraft.network.protocol.ping.ServerboundPingRequestPacket(stamp), Long.toString(stamp));
        for (String id : new String[] { "minecraft:stone", "minecraft:oak_planks" })
            say("play/recipe_book_seen_recipe", new ServerboundRecipeBookSeenRecipePacket(new net.minecraft.world.item.crafting.RecipeHolder<net.minecraft.world.item.crafting.Recipe<?>>(ResourceLocation.parse(id), null)), id);
        for (String tab : new String[] { "minecraft:story/root", "minecraft:nether/root" })
            say("play/seen_advancements", new ServerboundSeenAdvancementsPacket(ServerboundSeenAdvancementsPacket.Action.OPENED_TAB, ResourceLocation.parse(tab)), 0, tab);
        say("play/seen_advancements", ServerboundSeenAdvancementsPacket.closedScreen(), 1, "");

        String out = args[0];
        write(out + "/sends.asked.gz", askedBytes);
        write(out + "/sends.said.gz", saidBytes);
        System.out.println(cases + " packets");
        Runtime.getRuntime().halt(0);
    }

    static final List<Packet<?>> sent = new ArrayList<>();

    /** What vanilla's game mode, which its own clicks and keys go through, puts on the wire for each thing done. */
    static void gameMode() throws Exception {
        var mc = Vanilla.minecraft;
        var listener = net.minecraft.client.multiplayer.ClientPacketListener.class;
        var level = (net.minecraft.client.multiplayer.ClientLevel) Vanilla.get(Stage.connection, listener, "level");
        Vanilla.set(Stage.connection, net.minecraft.client.multiplayer.ClientCommonPacketListenerImpl.class, "connection", new net.minecraft.network.Connection(net.minecraft.network.protocol.PacketFlow.CLIENTBOUND) {
            @Override public void send(Packet<?> packet) { sent.add(packet); }
        });
        Vanilla.set(Stage.connection, listener, "localGameProfile", new com.mojang.authlib.GameProfile(new UUID(0, 0), "Steve"));
        var me = new net.minecraft.client.player.LocalPlayer(mc, level, Stage.connection, new net.minecraft.stats.StatsCounter(), new net.minecraft.client.ClientRecipeBook(), false, false);
        me.input = new net.minecraft.client.player.Input();
        var type = net.minecraft.client.multiplayer.MultiPlayerGameMode.class;
        var mode = Vanilla.blank(type);
        Vanilla.set(mode, type, "minecraft", mc);
        Vanilla.set(mode, type, "connection", Stage.connection);
        Vanilla.set(mode, type, "localPlayerMode", net.minecraft.world.level.GameType.SURVIVAL);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "player", me);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "gameMode", mode);

        for (int w : new int[] { 1, 7, 100 }) for (int b : new int[] { 0, 2, 19 })
            did("handleInventoryButtonClick", ServerboundContainerButtonClickPacket.class, () -> mode.handleInventoryButtonClick(w, b), w, b);
        // A crafter's slot switched off or on, said by the game mode and as the packet alone.
        for (int slot : new int[] { 0, 4, 8 }) for (int w : new int[] { 1, 100 }) for (boolean takes : new boolean[] { false, true }) {
            did("handleSlotStateChanged", ServerboundContainerSlotStateChangedPacket.class, () -> mode.handleSlotStateChanged(slot, w, takes), slot, w, takes);
            say("play/container_slot_state_changed", new ServerboundContainerSlotStateChangedPacket(slot, w, takes), slot, w, takes);
        }
        for (int slot : new int[] { 0, 9, 35 }) did("handlePickItem", ServerboundPickItemPacket.class, () -> mode.handlePickItem(slot), slot);
        for (String id : new String[] { "stone", "oak_planks", "diamond_pickaxe" }) for (boolean all : new boolean[] { false, true }) for (int w : new int[] { 1, 7 })
            did("handlePlaceRecipe", ServerboundPlaceRecipePacket.class, () -> mode.handlePlaceRecipe(w, new net.minecraft.world.item.crafting.RecipeHolder<net.minecraft.world.item.crafting.Recipe<?>>(ResourceLocation.withDefaultNamespace(id), null), all), w, "minecraft:" + id, all);
        did("releaseUsingItem", ServerboundPlayerActionPacket.class, () -> mode.releaseUsingItem(me), 0);
        for (int slot : new int[] { 3, 8, 0 }) {
            me.getInventory().selected = slot;
            did("ensureHasSentCarriedItem", ServerboundSetCarriedItemPacket.class, () -> {
                var m = type.getDeclaredMethod("ensureHasSentCarriedItem"); m.setAccessible(true); m.invoke(mode);
            }, slot);
        }
        var entity = new net.minecraft.world.entity.item.ItemEntity(net.minecraft.world.entity.EntityType.ITEM, level);
        entity.setPos(8.5, 65, 8.5);
        for (int id : NUMBERS) for (boolean sneaks : new boolean[] { false, true }) {
            entity.setId(id);
            me.input.shiftKeyDown = sneaks;
            did("attack", ServerboundInteractPacket.class, () -> mode.attack(me, entity), id, sneaks);
            did("interact", ServerboundInteractPacket.class, () -> mode.interact(me, entity, InteractionHand.MAIN_HAND), id, sneaks);
            for (float[] at : new float[][] { { 0f, 0f, 0f }, { 0.25f, 1.5f, -0.5f }, { -0.75f, 0.25f, 1.75f } })
                did("interactAt", ServerboundInteractPacket.class, () -> mode.interactAt(me, entity, new net.minecraft.world.phys.EntityHitResult(entity, new Vec3(8.5 + at[0], 65 + at[1], 8.5 + at[2])), InteractionHand.MAIN_HAND), id, at[0], at[1], at[2], sneaks);
        }
        // Letting go of a half dug block, and turning from it to another, asked of the game mode's own two functions.
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "level", level);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "tutorial", Vanilla.blank(net.minecraft.client.tutorial.Tutorial.class));
        for (int[] c : CELLS) {
            var held = new BlockPos(c[0], c[1], c[2]);
            Vanilla.set(mode, type, "isDestroying", true);
            Vanilla.set(mode, type, "destroyBlockPos", held);
            did("stopDestroyBlock", ServerboundPlayerActionPacket.class, () -> mode.stopDestroyBlock(), c[0], c[1], c[2], 0);
            for (Direction face : Direction.values()) {
                Vanilla.set(mode, type, "isDestroying", true);
                Vanilla.set(mode, type, "destroyBlockPos", held);
                did("startDestroyBlock", ServerboundPlayerActionPacket.class, () -> mode.startDestroyBlock(held.above(), face), c[0], c[1], c[2], face.get3DDataValue());
            }
        }
        Vanilla.set(mode, type, "isDestroying", false);
        Vanilla.set(mode, type, "localPlayerMode", net.minecraft.world.level.GameType.CREATIVE);
        for (String[] stack : new String[][] { { "stone", "1" }, { "diamond_sword", "1" }, { "egg", "16" } }) {
            var item = BuiltInRegistries.ITEM.get(ResourceLocation.withDefaultNamespace(stack[0]));
            int count = Integer.parseInt(stack[1]), number = BuiltInRegistries.ITEM.getId(item);
            for (int slot : new int[] { 5, 36, 45 })
                did("handleCreativeModeItemAdd", ServerboundSetCreativeModeSlotPacket.class, () -> mode.handleCreativeModeItemAdd(new ItemStack(item, count), slot), slot, number, count);
            did("handleCreativeModeItemDrop", ServerboundSetCreativeModeSlotPacket.class, () -> mode.handleCreativeModeItemDrop(new ItemStack(item, count)), number, count);
        }
        digging(mode, me, (Stage) level);
    }

    /** The attack button held on one block tick after tick, as `Minecraft` puts it to the game mode: every block action
     *  the server is then told of. The stand-in block stays, so only one click strikes it. */
    static void digging(net.minecraft.client.multiplayer.MultiPlayerGameMode mode, net.minecraft.client.player.LocalPlayer me, Stage level) throws Exception {
        var mc = Vanilla.minecraft;
        var type = net.minecraft.client.multiplayer.MultiPlayerGameMode.class;
        var sounds = Vanilla.blank(net.minecraft.client.sounds.SoundManager.class);
        Vanilla.set(sounds, net.minecraft.client.sounds.SoundManager.class, "soundEngine", Vanilla.blank(net.minecraft.client.sounds.SoundEngine.class));
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "soundManager", sounds);
        var handler = Vanilla.get(level, net.minecraft.client.multiplayer.ClientLevel.class, "blockStatePredictionHandler");
        var sequence = handler.getClass().getDeclaredField("currentSequenceNr");
        sequence.setAccessible(true);
        level.silentEvents = true;
        me.setOnGround(true);
        // Block, what is in hand, what it is swapped for and before which tick, how many ticks, creative.
        Object[][] runs = {
            { "stone", "diamond_pickaxe", "", 99, 4, false }, { "stone", "diamond_pickaxe", "", 99, 6, false }, { "stone", "diamond_pickaxe", "", 99, 20, false },
            { "dirt", "air", "", 99, 16, false }, { "obsidian", "diamond_pickaxe", "", 99, 30, false },
            { "stone", "diamond_pickaxe", "air", 3, 40, false }, { "stone", "air", "diamond_pickaxe", 3, 12, false },
            { "stone", "diamond_pickaxe", "diamond_pickaxe", 3, 8, false }, { "stone", "diamond_pickaxe", "iron_pickaxe", 3, 12, false },
            { "torch", "air", "", 99, 1, false }, { "short_grass", "diamond_sword", "", 99, 1, false },
            { "stone", "air", "", 99, 1, true }, { "stone", "air", "", 99, 6, true }, { "stone", "air", "", 99, 7, true }, { "stone", "air", "", 99, 20, true },
            { "stone", "diamond_sword", "", 99, 13, true }, { "obsidian", "stone", "egg", 3, 13, true },
        };
        for (Object[] run : runs) {
            String block = (String) run[0], held = (String) run[1], other = (String) run[2];
            int swap = (Integer) run[3], ticks = (Integer) run[4];
            boolean creative = (Boolean) run[5];
            var state = BuiltInRegistries.BLOCK.get(ResourceLocation.withDefaultNamespace(block)).defaultBlockState();
            var first = BuiltInRegistries.ITEM.get(ResourceLocation.withDefaultNamespace(held));
            var second = other.isEmpty() ? first : BuiltInRegistries.ITEM.get(ResourceLocation.withDefaultNamespace(other));
            level.block = state;
            me.getInventory().selected = 0;
            me.getInventory().items.set(0, new ItemStack(first));
            me.getInventory().items.set(1, new ItemStack(second));
            Vanilla.set(mode, type, "localPlayerMode", creative ? net.minecraft.world.level.GameType.CREATIVE : net.minecraft.world.level.GameType.SURVIVAL);
            Vanilla.set(mode, type, "isDestroying", false);
            Vanilla.set(mode, type, "destroyDelay", 0);
            Vanilla.set(mode, type, "destroyProgress", 0f);
            Vanilla.set(mode, type, "destroyTicks", 0f);
            Vanilla.set(mode, type, "destroyBlockPos", new BlockPos(-1, -1, -1));
            Vanilla.set(mode, type, "destroyingItem", ItemStack.EMPTY);
            int from = sequence.getInt(handler) + 1;
            sent.clear();
            boolean instant = !creative && state.getDestroyProgress(me, level, Stage.AT) >= 1f;
            for (int t = 0; t < ticks; t++) {
                if (t == swap) me.getInventory().selected = 1;
                if (t == 0) mode.startDestroyBlock(Stage.AT, Direction.UP);
                // A block gone at the click is air to the same tick's holding.
                if (t > 0 || !instant) mode.continueDestroyBlock(Stage.AT, Direction.UP);
            }
            var frames = new ByteArrayOutputStream();
            for (var packet : sent) if (packet instanceof ServerboundPlayerActionPacket action) {
                var bytes = encode(play, action);
                frames.write(bytes.length);
                frames.write(bytes);
            }
            if (frames.size() == 0) throw new IllegalStateException("digging " + block + " said nothing");
            said("mode/continueDestroyBlock", frames.toByteArray(), creative, Block.getId(state), BuiltInRegistries.ITEM.getId(first), BuiltInRegistries.ITEM.getId(second), Math.min(swap, ticks), ticks, from);
        }
        level.block = net.minecraft.world.level.block.Blocks.AIR.defaultBlockState();
    }

    interface Doing { void run() throws Exception; }

    /** One thing done, and the packet of that kind it sent. What it goes on to do to the stand-in world is not asked. */
    @SuppressWarnings("unchecked")
    static void did(String method, Class<?> kind, Doing doing, Object... values) throws Exception {
        sent.clear();
        Throwable after = null;
        try { doing.run(); } catch (Exception e) { after = e; }
        for (var packet : sent) if (kind.isInstance(packet)) {
            say("mode/" + method, (Packet<? super ServerGamePacketListener>) packet, values);
            return;
        }
        throw new IllegalStateException(method + " sent no " + kind.getSimpleName(), after);
    }

    static Optional<net.minecraft.core.Holder<net.minecraft.world.effect.MobEffect>> effect(String name) {
        return name.isEmpty() ? Optional.empty() : Optional.of(BuiltInRegistries.MOB_EFFECT.getHolder(ResourceLocation.withDefaultNamespace(name)).orElseThrow());
    }

    static void say(String name, Packet<? super ServerGamePacketListener> packet, Object... values) throws IOException {
        said(name, encode(play, packet), values);
    }

    @SuppressWarnings("unchecked")
    static <L extends net.minecraft.network.PacketListener, B extends io.netty.buffer.ByteBuf> byte[] encode(ProtocolInfo<L> protocol, Packet<? super L> packet) {
        var buf = Unpooled.buffer();
        ((net.minecraft.network.codec.StreamCodec<io.netty.buffer.ByteBuf, Packet<? super L>>) (net.minecraft.network.codec.StreamCodec<?, ?>) protocol.codec()).encode(buf, packet);
        var bytes = new byte[buf.readableBytes()];
        buf.readBytes(bytes);
        return bytes;
    }

    static void said(String name, byte[] bytes, Object... values) throws IOException {
        asked.writeUTF(name);
        asked.writeByte(values.length);
        var told = new StringBuilder();
        for (Object v : values) {
            String text = v instanceof Boolean b ? (b ? "1" : "0") : v instanceof Float f ? Integer.toString(Math.round(f * 100)) : v.toString();
            var utf = text.getBytes(java.nio.charset.StandardCharsets.UTF_8);
            asked.writeShort(utf.length);
            asked.write(utf);
            told.append(told.isEmpty() ? "" : " ").append(text);
        }
        said.writeUTF("sends " + name);
        said.writeUTF(told.toString());
        said.writeShort(bytes.length);
        said.write(bytes);
        cases++;
    }

    static void write(String to, ByteArrayOutputStream body) throws IOException {
        try (var file = new DataOutputStream(new GZIPOutputStream(Files.newOutputStream(Path.of(to))))) { file.writeInt(cases); body.writeTo(file); }
    }
}
