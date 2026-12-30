// Photographs site/dist as a reader sees it, to check the page before anybody deploys it.
//
//   node tools/showcase/shoot-page.mjs OUTDIR
//
// Writes desktop.png, light.png (another theme picked), section.png, viewer.png and phone.png, and fails on a
// broken picture, a script error or a page wider than its window. Chrome is driven over a pipe, so it cannot
// outlive this script, and its profile is deleted. $BROWSER names another Chrome.
import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const out = resolve(process.argv[2] ?? "out/showcase-page");
const page = resolve(fileURLToPath(import.meta.url), "../../../site/dist/index.html");
const chrome = [process.env.BROWSER, "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
    "C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe"].find((p) => p && existsSync(p));
if (!existsSync(page)) throw new Error("no page yet: run tools/showcase.ps1");
if (!chrome) throw new Error("Chrome was not found; set BROWSER to it");
mkdirSync(out, { recursive: true });

const profile = mkdtempSync(join(tmpdir(), "bertbrowser-page-"));
const child = spawn(chrome, ["--headless=new", "--disable-gpu", "--hide-scrollbars", "--no-first-run", "--do-not-de-elevate",
    `--user-data-dir=${profile}`, "--remote-debugging-pipe", "about:blank"], { stdio: ["ignore", "ignore", "ignore", "pipe", "pipe"] });
const exited = new Promise((done) => child.once("exit", done));
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const waiting = new Map(), problems = [];
let next = 0, unread = "", session;
child.stdio[3].on("error", () => {});
child.stdio[4].setEncoding("utf8").on("data", (text) => {
    const parts = (unread + text).split("\0");
    unread = parts.pop();
    for (const m of parts.map((p) => JSON.parse(p))) {
        if (m.method === "Runtime.exceptionThrown") problems.push(m.params.exceptionDetails.exception?.description ?? m.params.exceptionDetails.text);
        const w = waiting.get(m.id);
        if (w) { waiting.delete(m.id); m.error ? w.fail(new Error(m.error.message)) : w.done(m.result); }
    }
});
const send = (method, params = {}) => new Promise((done, fail) => {
    const id = ++next;
    waiting.set(id, { done, fail });
    setTimeout(() => waiting.delete(id) && fail(new Error(`${method} did not answer`)), 20000).unref();
    child.stdio[3].write(`${JSON.stringify({ id, method, params, sessionId: session })}\0`);
});
const run = async (expression) => (await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true })).result.value;
const shot = async (name) => writeFileSync(join(out, `${name}.png`), Buffer.from((await send("Page.captureScreenshot")).data, "base64"));
const size = (width, height, scale, mobile) => send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: scale, mobile });
const check = async (at) => {
    const wide = await run("document.documentElement.scrollWidth - innerWidth");
    if (wide > 0) problems.push(`${at}: the page is ${wide}px wider than the window`);
};

try {
    const { targetInfos } = await send("Target.getTargets");
    session = (await send("Target.attachToTarget", { targetId: targetInfos.find((t) => t.type === "page").targetId, flatten: true })).sessionId;
    await send("Runtime.enable");
    await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: "dark" }, { name: "prefers-reduced-motion", value: "reduce" }] });
    await size(1440, 1000, 1, false);
    await send("Page.navigate", { url: pathToFileURL(page).href });
    await sleep(1200);
    await run("document.querySelectorAll('img[loading]').forEach((i) => (i.loading = 'eager')); Promise.all([...document.images].filter((i) => i.src).map((i) => i.decode().catch(() => {})))");
    const broken = await run("[...document.images].filter((i) => i.getAttribute('src') && !i.naturalWidth).map((i) => i.src).join(', ')");
    if (broken) problems.push(`broken pictures: ${broken}`);
    await check("desktop");
    await shot("desktop");
    await run("document.querySelector('input[value=catppuccin-latte]').click(); document.querySelector('#stage').decode()");
    await sleep(200);
    await shot("light");
    await run("document.querySelector('input[value=synthwave]').click(); document.querySelector('#tools').scrollIntoView()");
    await sleep(300);
    await shot("section");
    await size(1440, 3400, 0.6, false);
    await sleep(300);
    await shot("long");
    await size(1440, 1000, 1, false);
    await run("document.querySelector('#rename .frame').click(); document.querySelector('#viewer img').decode()");
    await sleep(200);
    await shot("viewer");
    await run("document.querySelector('#viewer').close(); document.querySelector('input[value=tokyo-night]').click(); scrollTo(0, 0)");
    await size(390, 844, 2, true);
    await sleep(400);
    await check("phone");
    await shot("phone");
    await run("document.querySelector('#find').scrollIntoView()");
    await sleep(300);
    await shot("phone-section");
} finally {
    send("Browser.close").catch(() => {});
    await Promise.race([exited, sleep(5000)]);
    if (child.exitCode === null) spawnSync("taskkill", ["/pid", String(child.pid), "/T", "/F"], { stdio: "ignore" });
    await Promise.race([exited, sleep(3000)]);
    rmSync(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
}
if (problems.length) { console.error(problems.join("\n")); process.exit(1); }
console.log(`the page is sound; pictures in ${out}`);
