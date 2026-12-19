"""Build an isolated Fabric reference from the exact installed 0.16.7 artifacts."""
import hashlib
import shutil
import zipfile

from boot_inputs import download

LIBRARIES = {
    "net/fabricmc/fabric-loader/0.16.7/fabric-loader-0.16.7.jar": "18ce52a3228434ba2aa8c1936728ef4eacad64b8",
    "net/fabricmc/intermediary/1.21.1/intermediary-1.21.1.jar": "4b96f58657aa282efa6bb8ae9369c2d42cf96e8c",
    "net/fabricmc/sponge-mixin/0.15.3+mixin.0.8.7/sponge-mixin-0.15.3+mixin.0.8.7.jar": "51ee0a44ab05f6fddd66b09e66b3a16904f9c55d",
    "org/ow2/asm/asm/9.7.1/asm-9.7.1.jar": "f0ed132a49244b042cd0e15702ab9f2ce3cc8436",
    "org/ow2/asm/asm-analysis/9.7.1/asm-analysis-9.7.1.jar": "f97a3b319f0ed6a8cd944dc79060d3912a28985f",
    "org/ow2/asm/asm-commons/9.7.1/asm-commons-9.7.1.jar": "406c6a2225cfe1819f102a161e54cc16a5c24f75",
    "org/ow2/asm/asm-tree/9.7.1/asm-tree-9.7.1.jar": "3a53139787663b139de76b627fca0084ab60d32c",
    "org/ow2/asm/asm-util/9.7.1/asm-util-9.7.1.jar": "9e23359b598ec6b74b23e53110dd5c577adf2243",
}


def install(server, cache, game_jar, mod, *, registry_api=None):
    names = []
    for path, sha in LIBRARIES.items():
        artifact = download("https://maven.fabricmc.net/" + path, cache / "fabric" / path, sha)
        dest = server / "libraries" / path
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(artifact, dest)
        names.append("libraries/" + path)
    shutil.copyfile(game_jar, server / "server.jar")
    (server / "mods").mkdir()
    modules = ["fabric-api-base", "fabric-resource-loader-v0"]
    if registry_api is not None:
        api = registry_api
        with api.open("rb") as stream:
            if hashlib.file_digest(stream, "sha256").hexdigest() != (
                    "1cb46442dda6d3be9979a2619610eb1c1f6641cd7ed7cb3eec058589ce9eed46"):
                raise ValueError("Fabric API differs from the registry encoder reference")
        release = "0.116.18"
        modules += ["fabric-networking-api-v1", "fabric-registry-sync-v0"]
    else:
        release = "0.116.5"
        version = release + "+1.21.1"
        api = download(f"https://maven.fabricmc.net/net/fabricmc/fabric-api/fabric-api/{version}/fabric-api-{version}.jar",
                       cache / f"fabric-api-{version}.jar", "75f198a62690829b4bf38fc5cab80e04001a26f6")
    with zipfile.ZipFile(api) as bundle:
        for module in modules:
            (server / "mods" / (module + ".jar")).write_bytes(
                bundle.read(f"META-INF/jars/{module}-{release}.jar"))
    if mod:
        shutil.copyfile(mod, server / "mods/hyperprobe.jar")
    launch = server / "fabric-server-launch.jar"
    cp = "Class-Path: " + " ".join(names)
    with zipfile.ZipFile(launch, "w") as jar:
        jar.writestr("META-INF/MANIFEST.MF", "Manifest-Version: 1.0\r\n"
                     "Main-Class: net.fabricmc.loader.impl.launch.server.FabricServerLauncher\r\n"
                     + "\r\n ".join(cp[i:i+68] for i in range(0, len(cp), 68)) + "\r\n\r\n")
        jar.writestr("fabric-server-launch.properties",
                     "launch.mainClass=net.fabricmc.loader.impl.launch.knot.KnotServer\n")
    return launch
