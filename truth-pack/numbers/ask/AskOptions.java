import java.io.*;
import java.nio.file.*;
import java.util.*;
import java.util.zip.GZIPOutputStream;
import net.minecraft.client.Options;

/** What `Options.load` keeps of an `options.txt` and `Options.save` writes back: every option and every key, told each of the same spread of values. */
public class AskOptions {
    /** Each file tells every line the same value; what an option refuses it leaves as a new player has it. */
    static final String[] TOLD = { "true", "false", "0", "1", "2", "3", "4", "5", "7", "8", "12", "16", "32", "33", "70", "110", "120", "260", "600", "-1", "-2",
        "0.0", "0.015", "2.5E-4", "6.25E-8", "0.07762471166286916", "0.5128613839913648", "0.25", "0.5", "0.75", "1.0", "1.5", "2.5", "5.0", "10.0", "NaN", "", "abc", "\"fast\"", "\"false\"", "\"true\"", "fancy", "left", "right", "\"left\"", "\"right\"",
        "en_gb", "[]", "[\"vanilla\"]", "[\"file/a pack.zip\",\"vanilla\"]", "key.keyboard.q", "key.keyboard.unknown", "key.mouse.left", "key.mouse.4", "key.keyboard.left.shift", "key.keyboard.no.such", "scancode.40" };

    public static void main(String[] args) throws Exception {
        Vanilla.start();
        var mc = Vanilla.minecraft;
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "fixerUpper", net.minecraft.util.datafix.DataFixers.getDataFixer());
        var window = Vanilla.blank(com.mojang.blaze3d.platform.Window.class);
        Vanilla.set(window, com.mojang.blaze3d.platform.Window.class, "preferredFullscreenVideoMode", Optional.empty());
        Vanilla.set(mc, net.minecraft.client.Minecraft.class, "window", window);
        Path dir = Files.createTempDirectory(Path.of("/var/tmp"), "options");
        Path file = dir.resolve("options.txt");
        List<String> fresh = saved(dir, file, "");
        var asked = new ByteArrayOutputStream(); var said = new ByteArrayOutputStream();
        var a = new DataOutputStream(asked); var s = new DataOutputStream(said);
        List<String[]> files = new ArrayList<>();
        files.add(new String[] { "a new player", "" });
        for (String told : TOLD) {
            var text = new StringBuilder("version:3955\n");
            for (String line : fresh) if (!line.startsWith("version:")) {
                String name = line.substring(0, line.indexOf(':'));
                // The two lists of packs are read as JSON and one that is not a list stops the whole load: they are told only lists.
                // A key line naming no key stops the load there, so keys are told only keys' names; one file below tells a wrong one.
                if (name.startsWith("key_") && !(told.startsWith("key.k") && !told.endsWith("no.such") || told.startsWith("key.m") || told.startsWith("scancode."))) { text.append(line).append('\n'); continue; }
                text.append(name).append(':').append(name.toLowerCase(Locale.ROOT).endsWith("resourcepacks") && !told.startsWith("[") ? "[]" : told).append('\n');
            }
            files.add(new String[] { "told " + told, text.toString() });
        }
        files.add(new String[] { "one wrong key", "version:3955\nbobView:false\nkey_key.attack:key.keyboard.g\nkey_key.use:nonsense\nkey_key.forward:key.keyboard.h\nsoundCategory_music:0.5\nmodelPart_cape:false\nrenderDistance:5\n" });
        a.writeInt(files.size()); s.writeInt(files.size());
        for (String[] f : files) {
            a.writeUTF(f[1]);
            List<String> back = saved(dir, file, f[1]);
            s.writeUTF(f[0]); s.writeInt(back.size());
            for (String line : back) s.writeUTF(line);
        }
        Files.deleteIfExists(file); Files.delete(dir);
        for (var out : List.of(Map.entry("asked", asked), Map.entry("said", said)))
            try (var gz = new GZIPOutputStream(new FileOutputStream(args[0] + "/options." + out.getKey() + ".gz"))) { gz.write(out.getValue().toByteArray()); }
        System.out.println(files.size() + " options files, " + fresh.size() + " lines each");
        System.exit(0);
    }

    static List<String> saved(Path dir, Path file, String text) throws IOException {
        Files.deleteIfExists(file);
        if (!text.isEmpty()) Files.writeString(file, text);
        new Options(Vanilla.minecraft, dir.toFile()).save();
        return Files.readAllLines(file);
    }
}
