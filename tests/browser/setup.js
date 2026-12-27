// Once before all tests: builds Dobby and the club, and makes a certificate for the made-up addresses.
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

export default function setup() {
  if (!process.env.CLUB_PROGRAM) {
    const said = execFileSync(
      "cargo",
      ["test", "--locked", "-p", "dobby", "--test", "browser", "--no-run", "--message-format=json"],
      { cwd: join(import.meta.dirname, "../.."), encoding: "utf8", maxBuffer: 1 << 28, stdio: ["ignore", "pipe", "inherit"] },
    );
    const built = said.split("\n").filter(Boolean).map((line) => JSON.parse(line));
    process.env.CLUB_PROGRAM = built.find((one) => one.target?.name === "browser" && one.executable).executable;
  }
  const folder = mkdtempSync(join(tmpdir(), "dobby-browser-"));
  process.env.CLUB_CERTIFICATE = folder;
  execFileSync("openssl", [
    "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-days", "2",
    "-subj", "/CN=club.test", "-addext", "subjectAltName=DNS:dobby.club.test,DNS:officers.club.test",
    "-keyout", join(folder, "key"), "-out", join(folder, "certificate"),
  ], { stdio: "ignore" });
  return () => rmSync(folder, { recursive: true });
}
