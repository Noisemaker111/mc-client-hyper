//! Runs the same callers on the pinned JDK against a real temporary folder
//! and in the interpreter against the in-memory namespace.
use super::*;
use crate::platform_loader::PlatformClassIndex;
use std::{env, fs, process::Command};

const SOURCES: [&str; 3] = ["ChannelCalls", "PinnedCalls", "LegacyFileCalls"];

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

    public static void main(String[] args) {
        for (String method : new String[] {"legacyCreated", "legacyStream", "legacyErrors"}) {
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
    ] {
        assert!(
            st.directories
                .size_of(&root.join("config").join(name))
                .is_some(),
            "{name}"
        );
    }
}
