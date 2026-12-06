// Snapshot authored UTF-8 files at build time. No filesystem access in a Worker.
import { mkdir, readFile, writeFile } from "node:fs/promises";

const base = new URL("./skills/region-status/", import.meta.url);
const files = {};
for (const name of ["SKILL.md", "references/units.md"]) {
  const bytes = await readFile(new URL(name, base));
  files[name] = { text: new TextDecoder("utf-8", { fatal: true }).decode(bytes) };
}
const target = new URL("./src/.generated/", import.meta.url);
await mkdir(target, { recursive: true });
await writeFile(
  new URL("skills.ts", target),
  "export const skillFiles: Readonly<Record<string, Readonly<Record<string, { text: string }>>>> = " +
    JSON.stringify({ "region-status": files }) +
    ";\n",
);
