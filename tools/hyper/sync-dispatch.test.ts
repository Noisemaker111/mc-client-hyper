import { expect, test } from "bun:test";
import { planMirror } from "./sync-dispatch";

test("a server split into a module folder reaches the mirror and deleted modules leave it", () => {
  const server = [
    "mchyper-jvmrt/src/lib.rs",
    "mchyper-jvmrt/src/mod_shims.rs",
    "mchyper-jvmrt/src/mod_shims/strings.rs",
    "mchyper-jvmrt/src/mod_shims/strings/tests.rs",
    "mchyper-aot/src/object_aot.rs",
    "mchyper-aot/src/object_aot/cache.rs",
    "mchyper-aot/src/server_only.rs",
    "mchyper-server/src/main.rs",
  ];
  const mirror = [
    "mchyper-jvmrt-core/src/lib.rs",
    "mchyper-jvmrt-core/src/mod_shims.rs",
    "mchyper-jvmrt-core/src/mod_shims/preview_tests.rs",
    "mchyper-aot/src/object_aot.rs",
  ];
  expect(planMirror(server, mirror)).toEqual({
    copy: [
      "mchyper-aot/src/object_aot.rs",
      "mchyper-aot/src/object_aot/cache.rs",
      "mchyper-jvmrt/src/mod_shims.rs",
      "mchyper-jvmrt/src/mod_shims/strings.rs",
      "mchyper-jvmrt/src/mod_shims/strings/tests.rs",
    ],
    prune: ["mchyper-jvmrt-core/src/mod_shims/preview_tests.rs"],
  });
});
