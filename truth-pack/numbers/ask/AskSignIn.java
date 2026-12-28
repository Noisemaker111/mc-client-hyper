import com.mojang.authlib.Environment;
import com.mojang.authlib.GameProfile;
import com.mojang.authlib.yggdrasil.YggdrasilAuthenticationService;
import com.sun.net.httpserver.HttpServer;
import io.netty.buffer.ByteBuf;
import io.netty.buffer.Unpooled;
import java.io.*;
import java.math.BigInteger;
import java.net.InetSocketAddress;
import java.net.Proxy;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.security.*;
import java.security.interfaces.RSAPrivateKey;
import java.security.interfaces.RSAPublicKey;
import java.time.Duration;
import java.util.*;
import java.util.zip.GZIPOutputStream;
import javax.crypto.Cipher;
import javax.crypto.spec.SecretKeySpec;
import net.minecraft.client.User;
import net.minecraft.client.multiplayer.ClientHandshakePacketListenerImpl;
import net.minecraft.client.multiplayer.TransferState;
import net.minecraft.network.*;
import net.minecraft.network.chat.Component;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.PacketFlow;
import net.minecraft.network.protocol.common.ClientboundStoreCookiePacket;
import net.minecraft.network.protocol.cookie.ClientboundCookieRequestPacket;
import net.minecraft.network.protocol.handshake.ClientIntent;
import net.minecraft.network.protocol.handshake.ClientIntentionPacket;
import net.minecraft.network.protocol.login.*;
import net.minecraft.resources.ResourceLocation;
import net.minecraft.util.Crypt;

/** What vanilla's own login does: the server hash, the cipher, each answer of its login handler to each packet, and
 *  what its session service sends and says, against a made-up service and made-up keys. No account and no live server. */
public class AskSignIn {
    /** A connection that keeps what would be sent. */
    static final class Told extends Connection {
        final List<Packet<?>> sent = Collections.synchronizedList(new ArrayList<>());
        volatile Component gone;
        volatile boolean sealed;
        volatile int threshold = Integer.MIN_VALUE;
        Told() { super(PacketFlow.CLIENTBOUND); }
        @Override public void send(Packet<?> p) { sent.add(p); }
        @Override public void send(Packet<?> p, PacketSendListener then) { sent.add(p); if (then != null) then.onSuccess(); }
        @Override public void setEncryptionKey(Cipher in, Cipher out) { sealed = true; }
        @Override public void disconnect(Component why) { gone = why; }
        @Override public void setupCompression(int from, boolean validates) { threshold = from; }
        @Override public <T extends PacketListener> void setupInboundProtocol(ProtocolInfo<T> info, T listener) {}
        @Override public void setupOutboundProtocol(ProtocolInfo<?> info) {}
    }

    static final ByteArrayOutputStream askedBytes = new ByteArrayOutputStream(), saidBytes = new ByteArrayOutputStream();
    static final DataOutputStream asked = new DataOutputStream(askedBytes), said = new DataOutputStream(saidBytes);
    static final SecureRandom dice = new SecureRandom(new byte[] { 7 });
    static int status = 204;
    static net.minecraft.client.Minecraft mine;
    static String answer = "", request = "";
    static final String TOKEN = "made-up-token", NAME = "Tester";
    static final UUID WHO = new UUID(0x1122334455667788L, 0x99aabbccddeeff00L);

    static byte[] random(int n) { byte[] b = new byte[n]; dice.nextBytes(b); return b; }
    static void bytes(DataOutputStream to, byte[] b) throws IOException { to.writeInt(b.length); to.write(b); }

    public static void main(String[] args) throws Exception {
        // A login needs the registries named and the game object's user and session service: nothing is loaded for it.
        net.minecraft.SharedConstants.tryDetectVersion();
        net.minecraft.server.Bootstrap.bootStrap();
        var mc = (net.minecraft.client.Minecraft) Vanilla.UNSAFE.allocateInstance(net.minecraft.client.Minecraft.class);
        Path dir = Path.of(args[2], "game");
        Files.createDirectories(dir);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "gameDirectory", dir.toFile());
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "gameThread", Thread.currentThread());
        Vanilla.set(null, net.minecraft.client.Minecraft.class, "instance", mc);
        var options = new net.minecraft.client.Options(mc, dir.toFile());
        options.renderDistance().set(16);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "options", options);
        var telemetry = (net.minecraft.client.telemetry.ClientTelemetryManager) Vanilla.UNSAFE.allocateInstance(net.minecraft.client.telemetry.ClientTelemetryManager.class);
        Vanilla.set(telemetry, net.minecraft.client.telemetry.ClientTelemetryManager.class, "minecraft", mc);
        Vanilla.set(telemetry, net.minecraft.client.telemetry.ClientTelemetryManager.class, "outsideSessionSender", (java.util.function.Supplier<Object>) () -> net.minecraft.client.telemetry.TelemetryEventSender.DISABLED);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "telemetryManager", telemetry);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "userPropertiesFuture", java.util.concurrent.CompletableFuture.completedFuture(com.mojang.authlib.minecraft.UserApiService.OFFLINE_PROPERTIES));
        var web = HttpServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
        web.createContext("/", x -> {
            request = new String(x.getRequestBody().readAllBytes(), StandardCharsets.UTF_8);
            byte[] body = answer.getBytes(StandardCharsets.UTF_8);
            x.getResponseHeaders().add("Content-Type", "application/json");
            x.sendResponseHeaders(status, status == 204 ? -1 : body.length);
            if (status != 204) x.getResponseBody().write(body);
            x.close();
        });
        web.start();
        String host = "http://127.0.0.1:" + web.getAddress().getPort();
        var service = new YggdrasilAuthenticationService(Proxy.NO_PROXY, new Environment(host, host, "made-up")).createMinecraftSessionService();
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "minecraftSessionService", service);
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "user", new User(NAME, WHO, TOKEN, Optional.empty(), Optional.empty(), User.Type.MSA));

        mine = mc;
        var keys = new ArrayList<KeyPair>();
        var maker = KeyPairGenerator.getInstance("RSA");
        maker.initialize(1024, new SecureRandom(new byte[] { 3 }));
        for (int i = 0; i < 4; i++) keys.add(maker.generateKeyPair());
        hashes(keys);
        ciphers();
        steps(keys);
        joins(mc);
        opens();
        cookies();
        web.stop(0);
        write(args[0] + "/sign_in.asked.gz", askedBytes);
        write(args[0] + "/sign_in.said.gz", saidBytes);
        Runtime.getRuntime().halt(0);
    }

    static void write(String to, ByteArrayOutputStream body) throws IOException {
        try (var file = new GZIPOutputStream(Files.newOutputStream(Path.of(to)))) { body.writeTo(file); }
    }

    static void hashes(List<KeyPair> keys) throws Exception {
        int n = 48;
        asked.writeInt(n); said.writeInt(n);
        for (int i = 0; i < n; i++) {
            String id = i % 3 == 0 ? "" : "server" + i;
            byte[] secret = random(16), key = keys.get(i % keys.size()).getPublic().getEncoded();
            asked.writeUTF(id); bytes(asked, secret); bytes(asked, key);
            said.writeUTF(new BigInteger(Crypt.digestData(id, keys.get(i % keys.size()).getPublic(), new SecretKeySpec(secret, "AES"))).toString(16));
        }
    }

    static void ciphers() throws Exception {
        int[] sizes = { 1, 15, 16, 17, 64, 255, 1000, 4096 };
        asked.writeInt(sizes.length); said.writeInt(sizes.length);
        for (int size : sizes) {
            byte[] key = random(16), data = random(size);
            asked.write(key); bytes(asked, data);
            var secret = new SecretKeySpec(key, "AES");
            bytes(said, Crypt.getCipher(1, secret).update(data));
            bytes(said, Crypt.getCipher(2, secret).update(data));
        }
    }

    @SuppressWarnings("unchecked")
    static byte[] encoded(ProtocolInfo<?> protocol, Packet<?> p) {
        ByteBuf b = Unpooled.buffer();
        ((net.minecraft.network.codec.StreamCodec<ByteBuf, Packet<?>>) (Object) protocol.codec()).encode(b, p);
        byte[] out = new byte[b.readableBytes()]; b.readBytes(out);
        return out;
    }

    static byte[] wire(Packet<?> p) {
        boolean set = p instanceof net.minecraft.network.protocol.common.ServerboundCustomPayloadPacket || p instanceof net.minecraft.network.protocol.common.ServerboundClientInformationPacket;
        return encoded(set ? net.minecraft.network.protocol.configuration.ConfigurationProtocols.SERVERBOUND : LoginProtocols.SERVERBOUND, p);
    }

    static byte[] clientbound(Packet<?> p) { return encoded(LoginProtocols.CLIENTBOUND, p); }

    /** One packet told to vanilla's handler and to ours: what the handler sends, and the words it goes with. */
    static void step(String handled, String sends, Packet<?> packet, Map<ResourceLocation, byte[]> cookies, List<KeyPair> keys, KeyPair key, byte[] challenge) throws Exception {
        var line = new Told();
        var listener = new ClientHandshakePacketListenerImpl(line, mine, null, null, false, Duration.ZERO, c -> {}, cookies == null ? null : new TransferState(cookies));
        byte[] random = random(1040);
        status = 204;
        @SuppressWarnings("unchecked") var told = (Packet<ClientLoginPacketListener>) packet;
        told.handle(listener);
        for (int i = 0; i < 500 && sends != null && line.sent.isEmpty() && line.gone == null; i++) Thread.sleep(10);
        byte[] raw = clientbound(packet);
        asked.writeByte(raw[0]); bytes(asked, Arrays.copyOfRange(raw, 1, raw.length)); bytes(asked, random);
        var held = cookies == null ? Map.<ResourceLocation, byte[]>of() : cookies;
        asked.writeByte(held.size());
        for (var e : held.entrySet()) { asked.writeUTF(e.getKey().toString()); bytes(asked, e.getValue()); }
        said.writeUTF(handled); said.writeUTF(sends == null ? "" : sends);
        said.writeBoolean(key != null);
        if (key != null) {
            var hello = (ClientboundHelloPacket) packet;
            byte[] secret = Arrays.copyOfRange(random, 0, 16);
            said.writeUTF(new BigInteger(Crypt.digestData(hello.getServerId(), key.getPublic(), new SecretKeySpec(secret, "AES"))).toString(16));
            said.writeBoolean(hello.shouldAuthenticate());
            bytes(said, secret); bytes(said, challenge);
            said.writeUTF(((RSAPublicKey) key.getPublic()).getModulus().toString(16));
            said.writeUTF(((RSAPrivateKey) key.getPrivate()).getPrivateExponent().toString(16));
            if (!line.sealed) throw new IllegalStateException("vanilla did not begin to encipher");
        } else {
            said.writeByte(line.sent.size());
            for (var p : line.sent) bytes(said, wire(p));
            said.writeUTF(line.gone == null ? "" : line.gone.getString());
            said.writeBoolean(line.threshold != Integer.MIN_VALUE);
            said.writeInt(line.threshold);
        }
    }

    static void steps(List<KeyPair> keys) throws Exception {
        var all = new ArrayList<Object[]>();
        asked.writeInt(8 + 6 + 6 + 3 + 3 + 3);
        said.writeInt(8 + 6 + 6 + 3 + 3 + 3);
        for (int i = 0; i < 8; i++) {
            var key = keys.get(i % keys.size());
            byte[] challenge = random(4);
            step("login/hello", "login/key", new ClientboundHelloPacket(i % 2 == 0 ? "" : "s" + i, key.getPublic().getEncoded(), challenge, i < 6), null, keys, key, challenge);
        }
        for (int i = 0; i < 6; i++) step("login/custom_query", "login/custom_query_answer", ClientboundCustomQueryPacket.STREAM_CODEC.decode(query(i * 1000 + i, "made:up" + i, random(i * 7))), null, keys, null, null);
        for (int i = 0; i < 6; i++) {
            var name = ResourceLocation.parse("made:cookie" + i);
            var cookies = new LinkedHashMap<ResourceLocation, byte[]>();
            if (i % 2 == 0) cookies.put(name, random(1 + i * 31));
            step("login/cookie_request", "login/cookie_response", new ClientboundCookieRequestPacket(name), cookies, keys, null, null);
        }
        for (int threshold : new int[] { 0, 256, -1 }) step("login/login_compression", null, new ClientboundLoginCompressionPacket(threshold), null, keys, null, null);
        for (int i = 0; i < 3; i++) step("login/game_profile", "login/login_acknowledged", new ClientboundGameProfilePacket(new GameProfile(new UUID(i, -i), "n" + i), i == 0), null, keys, null, null);
        for (Component why : new Component[] { Component.literal("You are not white-listed"), Component.translatable("multiplayer.disconnect.not_whitelisted"), Component.translatable("multiplayer.disconnect.outdated_client", "1.21.1") }) step("login/login_disconnect", null, new ClientboundLoginDisconnectPacket(why), null, keys, null, null);
    }

    /** The handshake and hello a connection opens with. */
    static void opens() throws Exception {
        String[] names = { "Tester", "a", "Sixteen_Letters_" };
        asked.writeInt(names.length); said.writeInt(names.length);
        for (int i = 0; i < names.length; i++) {
            UUID who = i == 0 ? WHO : new UUID(dice.nextLong(), dice.nextLong());
            asked.writeUTF(names[i]); asked.writeUTF(who.toString().replace("-", ""));
            bytes(said, encoded(LoginProtocols.SERVERBOUND, new ServerboundHelloPacket(names[i], who)));
        }
        Object[][] to = { { "localhost", 25565, ClientIntent.LOGIN }, { "play.example.net", 1, ClientIntent.LOGIN }, { "10.0.0.7", 65535, ClientIntent.TRANSFER } };
        asked.writeInt(to.length); said.writeInt(to.length);
        for (var t : to) {
            var intent = (ClientIntent) t[2];
            asked.writeUTF((String) t[0]); asked.writeShort((Integer) t[1]); asked.writeByte(intent.id());
            bytes(said, encoded(net.minecraft.network.protocol.handshake.HandshakeProtocols.SERVERBOUND, new ClientIntentionPacket(767, (String) t[0], (Integer) t[1], intent)));
        }
    }

    /** A cookie stored and then asked for, in configuration and in play, by the listeners' own handlers. */
    static void cookies() throws Exception {
        asked.writeInt(8); said.writeInt(8);
        for (int i = 0; i < 8; i++) {
            boolean play = i % 2 == 1;
            var type = play ? net.minecraft.client.multiplayer.ClientPacketListener.class : net.minecraft.client.multiplayer.ClientConfigurationPacketListenerImpl.class;
            var listener = (net.minecraft.client.multiplayer.ClientCommonPacketListenerImpl) Vanilla.UNSAFE.allocateInstance(type);
            var line = new Told();
            var common = net.minecraft.client.multiplayer.ClientCommonPacketListenerImpl.class;
            Vanilla.set(listener, common, "connection", line);
            Vanilla.set(listener, common, "minecraft", mine);
            Vanilla.set(listener, common, "serverCookies", new HashMap<ResourceLocation, byte[]>());
            var kept = ResourceLocation.parse("made:kept" + i);
            // Every third one asks for a cookie that was never stored.
            var wanted = i % 3 == 2 ? ResourceLocation.parse("made:other") : kept;
            var store = new ClientboundStoreCookiePacket(kept, random(i * 40));
            var ask = new ClientboundCookieRequestPacket(wanted);
            listener.handleStoreCookie(store);
            listener.handleRequestCookie(ask);
            ProtocolInfo<?> from = play ? net.minecraft.network.protocol.game.GameProtocols.CLIENTBOUND_TEMPLATE.bind(net.minecraft.network.RegistryFriendlyByteBuf.decorator(net.minecraft.core.RegistryAccess.EMPTY)) : net.minecraft.network.protocol.configuration.ConfigurationProtocols.CLIENTBOUND;
            ProtocolInfo<?> back = play ? net.minecraft.network.protocol.game.GameProtocols.SERVERBOUND_TEMPLATE.bind(net.minecraft.network.RegistryFriendlyByteBuf.decorator(net.minecraft.core.RegistryAccess.EMPTY)) : net.minecraft.network.protocol.configuration.ConfigurationProtocols.SERVERBOUND;
            byte[] first = encoded(from, store), second = encoded(from, ask);
            asked.writeByte(play ? 1 : 0);
            asked.writeByte(first[0]); bytes(asked, Arrays.copyOfRange(first, 1, first.length));
            asked.writeByte(second[0]); bytes(asked, Arrays.copyOfRange(second, 1, second.length));
            bytes(said, encoded(back, line.sent.get(0)));
        }
    }

    static net.minecraft.network.FriendlyByteBuf query(int id, String channel, byte[] data) {
        var b = new net.minecraft.network.FriendlyByteBuf(Unpooled.buffer());
        b.writeVarInt(id); b.writeUtf(channel); b.writeBytes(data);
        return b;
    }

    /** What the session service is sent, and what the player is told for each thing it can answer. */
    static void joins(net.minecraft.client.Minecraft mc) throws Exception {
        String[][] answers = {
            { "204", "" },
            { "403", "{\"error\":\"ForbiddenOperationException\",\"errorMessage\":\"Invalid token\"}" },
            { "403", "{\"error\":\"InsufficientPrivilegesException\",\"path\":\"/session/minecraft/join\"}" },
            { "403", "{\"error\":\"UserBannedException\",\"path\":\"/session/minecraft/join\"}" },
            { "401", "{\"path\":\"/session/minecraft/join\"}" },
            { "403", "{\"error\":\"multiplayer.access.banned\"}" },
            { "403", "{\"error\":\"FORCED_USERNAME_CHANGE\"}" },
            { "403", "{\"error\":\"insufficientprivilegesexception\"}" },
            { "404", "{\"error\":\"NotFound\",\"errorMessage\":\"No such profile\"}" },
            { "400", "{\"error\":\"BadRequest\"}" },
            { "429", "{}" },
            { "401", "" },
            { "500", "{}" },
            { "503", "" },
        };
        // The hello that asks for a join, and the hash the handler then sends.
        var maker = KeyPairGenerator.getInstance("RSA");
        maker.initialize(1024, new SecureRandom(new byte[] { 9 }));
        var key = maker.generateKeyPair();
        asked.writeInt(answers.length); said.writeInt(answers.length);
        for (var one : answers) {
            status = Integer.parseInt(one[0]); answer = one[1]; request = "";
            var line = new Told();
            var listener = new ClientHandshakePacketListenerImpl(line, mc, null, null, false, Duration.ZERO, c -> {}, null);
            new ClientboundHelloPacket("", key.getPublic().getEncoded(), random(4), true).handle(listener);
            for (int i = 0; i < 1500 && line.sent.isEmpty() && line.gone == null; i++) Thread.sleep(10);
            String reason = "";
            if (line.gone != null) reason = line.gone.getString();
            else if (line.sent.isEmpty()) throw new IllegalStateException("vanilla said nothing to " + status);
            var body = com.google.gson.JsonParser.parseString(request).getAsJsonObject();
            String hash = body.get("serverId").getAsString();
            asked.writeShort(status); asked.writeUTF(answer); asked.writeUTF(TOKEN); asked.writeUTF(body.get("selectedProfile").getAsString()); asked.writeUTF(hash);
            said.writeUTF(reason); said.writeUTF(request);
        }
    }
}
