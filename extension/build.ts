// Builds dist/chromium and dist/firefox. With an argument (chromium or firefox), only that one.
import { cp, mkdir, rm } from "node:fs/promises";
import { manifests } from "./manifest.mjs";

const root = import.meta.dir;
// AIDM_DEBUG=1 turns on timing logs ([AID ...] in the console).
const debug = process.env.AIDM_DEBUG === "1";
const only = process.argv[2];
if (only && !(only in manifests)) {
  console.error(`Unknown target: ${only}. Use ${Object.keys(manifests).join(" or ")}.`);
  process.exit(1);
}
for (const [target, manifest] of Object.entries(manifests)) {
  if (only && target !== only) continue;
  const out = `${root}/dist/${target}`;
  await rm(out, { recursive: true, force: true });
  await mkdir(out, { recursive: true });
  await cp(`${root}/static`, out, { recursive: true });
  await Bun.write(`${out}/manifest.json`, `${JSON.stringify(manifest, null, 2)}\n`);
  // Each script is standalone (IIFE), with no shared chunks: MV3 loads them one by one.
  for (const name of ["background", "content", "popup", "options", "batch", "images"]) {
    const result = await Bun.build({
      entrypoints: [`${root}/src/${name}.ts`],
      outdir: out,
      format: "iife",
      target: "browser",
      define: { __AIDM_DEBUG__: String(debug) },
    });
    if (!result.success) {
      for (const log of result.logs) console.error(log);
      process.exit(1);
    }
  }
  console.log(`dist/${target}${debug ? " (debug logs)" : ""}`);
}
