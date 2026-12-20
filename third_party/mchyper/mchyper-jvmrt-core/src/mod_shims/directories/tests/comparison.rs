//! Runs the same callers on the pinned JDK against a real temporary folder
//! and in the interpreter against the in-memory namespace.
use super::*;
use crate::platform_loader::PlatformClassIndex;
use std::{env, fs, process::Command};

const SOURCES: [&str; 3] = ["ChannelCalls", "PinnedCalls", "LegacyFileCalls"];

#[test]
#[ignore = "requires MCHYPER_FABRIC_PROFILE with original Fabric Loader libraries and Java 21"]
fn installed_fabric_launcher_matches_the_selected_side() {
    use crate::platform_loader::{FabricSide, discover_jmods_dir};
    let root = std::path::PathBuf::from(env::var_os("MCHYPER_FABRIC_PROFILE").unwrap());
    let libs = root.join("libraries");
    let jmods = discover_jmods_dir().expect("installed reference JDK");
    let index = Arc::new(PlatformClassIndex::from_dirs(&[&libs, &jmods]));
    let base = "net/fabricmc/loader/impl/launch/FabricLauncherBase";
    let get_launcher = "()Lnet/fabricmc/loader/impl/launch/FabricLauncher;";
    for (side, field, wrong_side) in [
        (FabricSide::Client, "CLIENT", FabricSide::Server),
        (FabricSide::Server, "SERVER", FabricSide::Client),
    ] {
        let mut loader = ModClassLoader::new();
        let mut rt = McRuntime::new();
        let (_, host) = register_default_mod_shims_with_probe(&mut loader);
        loader.set_platform_index(index.clone());
        let before = loader.invoke_static(base, "getLauncher", get_launcher, &[], &mut rt)
            .unwrap().unwrap();
        assert!(is_null_value(before));
        host.bind_fabric_profile(&mut loader, &mut rt, &root, side).unwrap();
        let launcher = loader.invoke_static(base, "getLauncher", get_launcher, &[], &mut rt)
            .unwrap().unwrap();
        let handle = launcher.as_ref().filter(|h| !h.is_null()).unwrap();
        let env = loader.read_platform_static(
            "net/fabricmc/api/EnvType", field, "Lnet/fabricmc/api/EnvType;", &mut rt,
        ).unwrap();
        let actual_env = loader.invoke_virtual(
            handle, "getEnvironmentType", "()Lnet/fabricmc/api/EnvType;", &[], &mut rt,
        ).unwrap();
        assert_eq!(actual_env, Some(env));
        let development = loader.invoke_virtual(handle, "isDevelopment", "()Z", &[], &mut rt)
            .unwrap();
        assert_eq!(development, Some(JValue::I32(0)));
        host.bind_fabric_profile(&mut loader, &mut rt, &root, side).unwrap();
        assert!(host.bind_fabric_profile(&mut loader, &mut rt, &root, wrong_side).is_err());
        assert_eq!(
            loader.invoke_static(base, "getLauncher", get_launcher, &[], &mut rt).unwrap(),
            Some(launcher),
        );
    }
}

// Legacy java.io creation and streams keep their callers here rather than
// in MMT: the expected strings are the pinned JDK 21.0.13 Windows results
// asserted below, and the same source runs against the isolated namespace.
const LEGACY_SOURCE: &str = r##"
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;

public class LegacyFileCalls {
    static String name(Throwable t) {
        return t.getClass().getSimpleName();
    }

    // Check the bytes independently of the decoded String.
    static void appendBytes(StringBuilder out, byte[] b, int n) {
        for (int i = 0; i < n; i++) {
            out.append((char) b[i]);
        }
    }

    public static String legacyCreated(String root) throws IOException {
        Path dir = Path.of(root, "config");
        StringBuilder out = new StringBuilder();
        File f = dir.resolve("legacy-created.txt").toFile();
        out.append(f.createNewFile()).append(f.exists()).append(f.isFile()).append(f.length()).append(',');
        out.append(f.createNewFile()).append(',');
        try { out.append(dir.resolve("none").resolve("child.txt").toFile().createNewFile()); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',');
        try { out.append(new File(f, "child.txt").createNewFile()); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',').append(dir.toFile().createNewFile()).append(',');
        out.append(f.length()).append(Files.size(f.toPath())).append(f.isDirectory());
        out.append(dir.resolve("missing.txt").toFile().length());
        return out.toString();
    }

    public static String legacyStream(String root) throws IOException {
        Path p = Path.of(root, "config", "legacy-out.txt");
        StringBuilder out = new StringBuilder();
        try (FileOutputStream fos = new FileOutputStream(p.toFile())) {
            fos.write('X');
            fos.write(new byte[] {65, 66, 67, 68}, 1, 2);
            out.append(Files.size(p));
        }
        out.append(',').append(Files.readString(p)).append(',');
        try (FileOutputStream fos = new FileOutputStream(p.toFile(), true)) {
            fos.write("YZ".getBytes(StandardCharsets.UTF_8));
        }
        out.append(Files.readString(p)).append(',');
        try (FileOutputStream fos = new FileOutputStream(p.toString())) {
            fos.write('q');
        }
        out.append(Files.readString(p));
        new FileOutputStream(p.toFile()).close();
        out.append(',').append(Files.size(p));
        try (FileWriter w = new FileWriter(p.toFile(), true)) { w.write("W1"); }
        try (OutputStreamWriter w = new OutputStreamWriter(
                new FileOutputStream(p.toFile(), true), StandardCharsets.UTF_8)) { w.write("W2"); }
        out.append(',').append(Files.readString(p));
        return out.toString();
    }

    public static String legacyErrors(String root) throws IOException {
        Path dir = Path.of(root, "config");
        StringBuilder out = new StringBuilder();
        try { new FileOutputStream(dir.resolve("none").resolve("x.txt").toFile()); out.append("opened"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',');
        try { new FileOutputStream(dir.resolve("none").resolve("x.txt").toFile(), true); out.append("opened"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',');
        try { new FileOutputStream(dir.toFile()); out.append("opened"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',');
        try { new FileOutputStream(dir.toFile(), true); out.append("opened"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',');
        Path p = dir.resolve("legacy-err.txt");
        Files.writeString(p, "abc");
        FileOutputStream fos = new FileOutputStream(p.toFile(), true);
        out.append(fos.getFD().valid());
        fos.write('d');
        fos.close();
        fos.close();
        out.append(fos.getFD().valid());
        try { fos.write('?'); out.append("wrote"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',');
        try { fos.write(new byte[0]); out.append("emptyOk"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',');
        try { fos.write(new byte[] {1}, 0, 5); out.append("wrote"); }
        catch (IndexOutOfBoundsException e) { out.append(name(e)); }
        out.append(',');
        try { fos.write((byte[]) null, 0, 0); out.append("wrote"); }
        catch (NullPointerException e) { out.append(name(e)); }
        out.append(',');
        try { fos.getFD().sync(); out.append("synced"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',').append(Files.readString(p)).append(',');
        FileOutputStream fos2 = new FileOutputStream(p.toFile(), true);
        try { fos2.getFD().sync(); out.append("synced"); }
        catch (IOException e) { out.append(name(e)); }
        fos2.close();
        return out.toString();
    }

    public static String legacyRead(String root) throws IOException {
        Path dir = Path.of(root, "config");
        Path p = dir.resolve("legacy-read.txt");
        String original = System.getProperty("line.separator");
        System.setProperty("line.separator", "changed");
        try {
            String sep = System.lineSeparator();
            if (!original.equals(sep) || System.lineSeparator() != sep)
                throw new AssertionError("line separator changed after property mutation");
            try (PrintWriter out = new PrintWriter(new FileOutputStream(p.toFile()))) {
                out.println("one");
                out.println();
            }
            if (!Files.readString(p).equals("one" + sep + sep)) throw new AssertionError("bad newlines");
        } finally {
            System.setProperty("line.separator", original);
        }
        Files.writeString(p, "ABCDE");
        StringBuilder out = new StringBuilder();
        FileInputStream fis = new FileInputStream(p.toFile());
        out.append(fis.getFD().valid()).append(fis.available()).append(',');
        out.append(fis.read()).append(fis.available()).append(',');
        byte[] b = new byte[10];
        int n = fis.read(b, 0, 3);
        out.append(n);
        appendBytes(out, b, n);
        out.append(fis.available()).append(',');
        n = fis.read(b);
        out.append(n);
        appendBytes(out, b, n);
        out.append(',');
        out.append(fis.read(b, 0, 5)).append(fis.read()).append(fis.read(b, 0, 0)).append(fis.available()).append(',');
        fis.close();
        try (FileInputStream f = new FileInputStream(p.toString())) {
            byte[] all = f.readAllBytes();
            appendBytes(out, all, all.length);
            out.append(':').append(new String(all, 1, 3, StandardCharsets.UTF_8));
            out.append(':').append(new String(all, StandardCharsets.UTF_8));
            byte[] mixed = {88, -61, -87, -19, -96, -128, 89};
            String decoded = new String(mixed, 1, 5, StandardCharsets.UTF_8);
            mixed[1] = 0;
            out.append(':').append(decoded.length()).append(':').append((int) decoded.charAt(0));
            out.append(':').append((int) decoded.charAt(1));
            try { new String(all, 3, 3, StandardCharsets.UTF_8); out.append("bad"); }
            catch (StringIndexOutOfBoundsException expected) { out.append(":bounds"); }
            out.append(f.read()).append(',');
        }
        try (FileInputStream f = new FileInputStream(p.toFile())) {
            byte[] head = f.readNBytes(2);
            appendBytes(out, head, head.length);
            byte[] rest = f.readAllBytes();
            appendBytes(out, rest, rest.length);
            out.append(',');
        }
        try (FileInputStream f = new FileInputStream(p.toFile())) {
            out.append(f.skip(2)).append(f.read()).append(f.skip(-1)).append(f.read()).append(f.skip(0)).append(',');
        }
        Path empty = dir.resolve("legacy-empty.txt");
        Files.writeString(empty, "");
        try (FileInputStream f = new FileInputStream(empty.toFile())) {
            out.append(f.read()).append(f.available()).append(f.readAllBytes().length).append(',');
        }
        try (FileInputStream f = new FileInputStream(p.toFile())) {
            out.append(f.read()).append(',');
            try (FileOutputStream fos = new FileOutputStream(p.toFile(), true)) { fos.write('F'); }
            byte[] grown = f.readAllBytes();
            appendBytes(out, grown, grown.length);
            out.append(',');
            Files.writeString(p, "x");
            out.append(f.read()).append(f.available());
        }
        return out.toString();
    }

    public static String legacyReadErrors(String root) throws IOException {
        Path dir = Path.of(root, "config");
        StringBuilder out = new StringBuilder();
        try { new FileInputStream(dir.resolve("missing.txt").toFile()); out.append("opened"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',');
        try { new FileInputStream(dir.toFile()); out.append("opened"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',');
        try { new FileInputStream(dir.resolve("none").resolve("x.txt").toFile()); out.append("opened"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',');
        Path p = dir.resolve("legacy-read-err.txt");
        Files.writeString(p, "abc");
        FileInputStream fis = new FileInputStream(p.toFile());
        out.append(fis.getFD().valid());
        byte[] b = new byte[3];
        try { fis.read(null, 0, 1); out.append("read"); }
        catch (NullPointerException e) { out.append(name(e)); }
        out.append(',');
        try { fis.read(b, -1, 1); out.append("read"); }
        catch (IndexOutOfBoundsException e) { out.append(name(e)); }
        out.append(',');
        try { fis.read(b, 0, -1); out.append("read"); }
        catch (IndexOutOfBoundsException e) { out.append(name(e)); }
        out.append(',');
        try { fis.read(b, 4, 0); out.append("read"); }
        catch (IndexOutOfBoundsException e) { out.append(name(e)); }
        out.append(',');
        try { fis.read(b, 2, 2); out.append("read"); }
        catch (IndexOutOfBoundsException e) { out.append(name(e)); }
        out.append(',');
        fis.close();
        out.append(fis.getFD().valid());
        try { fis.read(); out.append("read"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',');
        try { fis.read(b, 0, 2); out.append("read"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',');
        out.append(fis.read(b, 0, 0)).append(',');
        try { fis.read(null, 0, 0); out.append("read"); }
        catch (NullPointerException e) { out.append(name(e)); }
        out.append(',');
        try { fis.read(b, -1, 0); out.append("read"); }
        catch (IndexOutOfBoundsException e) { out.append(name(e)); }
        out.append(',');
        try { fis.available(); out.append("read"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',');
        try { fis.skip(1); out.append("read"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',');
        try { fis.skip(0); out.append("read"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',');
        try { fis.getFD().sync(); out.append("synced"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',');
        try { fis.readAllBytes(); out.append("read"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',');
        FileInputStream s1 = new FileInputStream(p.toFile());
        FileInputStream s2 = new FileInputStream(s1.getFD());
        out.append(s1.read()).append(s2.read()).append(s1.read()).append(s1.getFD().valid()).append(',');
        s1.close();
        out.append(s1.getFD().valid());
        try { s2.read(); out.append("read"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',');
        s2.close();
        out.append("closed,");
        FileOutputStream fos = new FileOutputStream(p.toFile(), true);
        FileInputStream fr = new FileInputStream(fos.getFD());
        try { fr.read(); out.append("read"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',');
        fos.write('d');
        fos.close();
        try { fr.read(); out.append("read"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',');
        FileInputStream fi = new FileInputStream(p.toFile());
        FileOutputStream fo = new FileOutputStream(fi.getFD());
        try { fo.write(88); out.append("wrote"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',');
        fo.close();
        try { fi.read(); out.append("read"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',');
        FileInputStream g = new FileInputStream(p.toFile());
        out.append(g.read()).append(',');
        try { g.skip(-5); out.append("skipped"); }
        catch (IOException e) { out.append(name(e)); }
        out.append(',').append(g.read());
        g.close();
        return out.toString();
    }

    public static void main(String[] args) {
        for (String method : new String[] {"legacyCreated", "legacyStream", "legacyErrors", "legacyRead", "legacyReadErrors"}) {
            String result;
            try {
                result = (String) LegacyFileCalls.class.getMethod(method, String.class).invoke(null, args[0]);
            } catch (ReflectiveOperationException e) {
                result = "!" + name(e.getCause() == null ? e : e.getCause());
            }
            System.out.println(method + "\t" + result.replace("\\", "\\\\").replace("\r", "\\r").replace("\n", "\\n"));
        }
    }
}
"##;

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('\r', "\\r")
        .replace('\n', "\\n")
}

#[test]
#[ignore = "set MCHYPER_JDK and MCHYPER_CONSTRUCTOR_RUN to the pinned Windows JDK 21 run"]
fn isolated_channels_match_selected_jdk_and_pinned_callers() {
    let home = PathBuf::from(env::var_os("MCHYPER_JDK").unwrap());
    let run = PathBuf::from(env::var_os("MCHYPER_CONSTRUCTOR_RUN").unwrap());
    let rows = |name: &str| -> Vec<(String, PathBuf)> {
        fs::read_to_string(run.join(name))
            .unwrap()
            .lines()
            .map(|row| {
                let (key, rest) = row.split_once('\t').unwrap();
                (
                    key.to_owned(),
                    PathBuf::from(rest.rsplit('\t').next().unwrap()),
                )
            })
            .collect()
    };
    // TerraBlender configures itself in its static initializer. YungsApi's
    // JSON helper writes the configuration of YUNG's structure mods.
    let inputs = rows("inputs.tsv");
    let jars: Vec<_> = ["105", "111"]
        .map(|index| inputs.iter().find(|(i, _)| i == index).unwrap().1.clone())
        .into();
    assert!(jars[0].to_string_lossy().contains("TerraBlender"));
    assert!(jars[1].to_string_lossy().contains("YungsApi"));
    // The game jar resolves YungsApi's class constants.
    let libraries: Vec<_> = rows("libraries.tsv")
        .into_iter()
        .chain(rows("declarations.tsv"))
        .map(|(_, path)| path)
        .collect();
    let classpath = env::join_paths(
        jars.iter()
            .chain(&libraries)
            .filter(|path| path.extension().is_some_and(|e| e == "jar")),
    )
    .unwrap();
    let dir = env::temp_dir().join(format!("mchyper-channels-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let root = dir.join("root");
    fs::create_dir_all(root.join("config")).unwrap();
    fs::create_dir_all(root.join("mods")).unwrap();
    let tool = |name: &str| {
        let mut cmd = Command::new(
            home.join("bin")
                .join(format!("{name}{}", env::consts::EXE_SUFFIX)),
        );
        cmd.current_dir(&dir);
        cmd
    };
    for class in SOURCES {
        let source = if class == "LegacyFileCalls" {
            LEGACY_SOURCE.to_owned()
        } else {
            oracle_source(class)
        };
        fs::write(dir.join(format!("{class}.java")), source).unwrap();
    }
    let compiled = tool("javac")
        .args(["-proc:none", "-cp"])
        .arg(&classpath)
        .args(SOURCES.map(|class| format!("{class}.java")))
        .status()
        .unwrap();
    assert!(compiled.success());
    let mut expected = Vec::new();
    let mut runtime_classpath = std::ffi::OsString::from(".");
    runtime_classpath.push(if cfg!(windows) { ";" } else { ":" });
    runtime_classpath.push(&classpath);
    for class in SOURCES {
        let output = tool("java")
            .args(["-Dstdout.encoding=UTF-8", "-cp"])
            .arg(&runtime_classpath)
            .arg(class)
            .arg(&root)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        for line in String::from_utf8(output.stdout).unwrap().lines() {
            let (method, result) = line.split_once('\t').unwrap();
            expected.push((class, method.to_owned(), result.to_owned()));
        }
    }
    let stock = |method: &str| &expected.iter().find(|(_, m, _)| m == method).unwrap().2;
    // Failing controls in stock Java.
    assert!(stock("seeked").contains("NonWritableChannelException"));
    assert_eq!(
        stock("ordered"),
        "BBAaazfivesixfourone|writtenBBAaazfivesixfourone|writtenzBBaAaonefivefoursix|written"
    );
    assert!(stock("terrablender").contains("|WritingException<AccessDeniedException|"));
    assert!(stock("yungs").ends_with("|NoSuchFileException"));
    assert_eq!(
        stock("legacyCreated"),
        "truetruetrue0,false,IOException,IOException,false,00false0"
    );
    assert_eq!(stock("legacyStream"), "3,XBC,XBCYZ,q,0,W1W2");
    assert_eq!(
        stock("legacyErrors"),
        "FileNotFoundException,FileNotFoundException,FileNotFoundException,FileNotFoundException,truefalseIOException,emptyOk,IndexOutOfBoundsException,NullPointerException,SyncFailedException,abcd,synced"
    );
    assert_eq!(
        stock("legacyRead"),
        "true5,654,3BCD1,1E,-1-100,ABCDE:BCD:ABCDE:2:233:65533:bounds-1,ABCDE,267-1670,-100,65,BCDEF,-10"
    );
    assert_eq!(
        stock("legacyReadErrors"),
        "FileNotFoundException,FileNotFoundException,FileNotFoundException,trueNullPointerException,IndexOutOfBoundsException,IndexOutOfBoundsException,IndexOutOfBoundsException,IndexOutOfBoundsException,falseIOException,IOException,0,NullPointerException,IndexOutOfBoundsException,IOException,IOException,IOException,SyncFailedException,IOException,979899true,falseIOException,closed,IOException,IOException,IOException,IOException,97,IOException,98"
    );
    let classes: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "class"))
        .map(|path| fs::read(path).unwrap())
        .collect();
    // Remove the stock files so the interpreter cannot see any of them.
    fs::remove_dir_all(&dir).unwrap();

    let mut loader = ModClassLoader::new();
    let (_, state) = register_default_mod_shims_with_state(&mut loader);
    loader.capture_platform_init_errors();
    loader.set_platform_index(Arc::new(PlatformClassIndex::from_jars(libraries)));
    loader.set_application_index(Arc::new(PlatformClassIndex::from_jars(jars)));
    for bytes in &classes {
        loader.define_class_bytes(bytes).unwrap();
    }
    loader.use_isolated_game_directory(root.clone());
    let mut rt = McRuntime::new();
    let mut failures = Vec::new();
    for (class, method, stock) in &expected {
        let arg = JValue::Ref(rt.heap.alloc_string(root.to_str().unwrap()));
        let result = loader.invoke_static(
            class,
            method,
            "(Ljava/lang/String;)Ljava/lang/String;",
            &[arg],
            &mut rt,
        );
        match result {
            Ok(Some(value)) if heap_string(&rt, value).is_some() => {
                let actual = escape(&heap_string(&rt, value).unwrap());
                if &actual != stock {
                    failures.push(format!("{method}: {actual:?} expected {stock:?}"));
                }
            }
            other => failures.push(format!("{method}: {other:?}")),
        }
    }
    assert!(!dir.exists(), "the interpreter wrote to the host");
    assert!(
        failures.is_empty(),
        "{}\n{:?}",
        failures.join("\n"),
        loader.platform_init_errors()
    );
    let st = lock(&state);
    for name in [
        "terrablender.toml",
        "yungs.json",
        "written.toml",
        "seek.bin",
        "legacy-created.txt",
        "legacy-out.txt",
        "legacy-err.txt",
        "legacy-read.txt",
        "legacy-read-err.txt",
        "legacy-empty.txt",
    ] {
        assert!(
            st.directories
                .size_of(&root.join("config").join(name))
                .is_some(),
            "{name}"
        );
    }
}
