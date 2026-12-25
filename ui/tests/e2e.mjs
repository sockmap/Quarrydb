import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdirSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, "..", "..");
const shots = join(here, "..", "test-results");
const port = Number(process.env.QUARRY_E2E_PORT ?? 41520);
const address = `http://127.0.0.1:${port}`;
const binary = join(root, "target", "release", process.platform === "win32" ? "quarry.exe" : "quarry");

const joined = `SELECT s.name, count(*) AS loads, sum(d.tonnes) AS tonnes
FROM shipments d
JOIN sites s ON s.id = d.site_id
WHERE d.shipped_on >= '2025-06-01' AND s.active
GROUP BY s.name
ORDER BY tonnes DESC`;

function startServer() {
  const server = spawn(binary, ["serve", "--port", String(port), "--data", join(root, "examples", "data")]);
  return new Promise((resolve, reject) => {
    server.stdout.once("data", () => resolve(server));
    server.once("error", reject);
    server.once("exit", (code) => reject(new Error(`server stopped with code ${code}`)));
  });
}

async function write(page, sql) {
  await page.locator(".cm-content").click();
  await page.keyboard.press("Control+a");
  await page.keyboard.press("Delete");
  await page.keyboard.insertText(sql);
}

async function runWith(page, sql) {
  await write(page, sql);
  const answer = page.waitForResponse((response) => response.url().endsWith("/api/query"));
  await page.keyboard.press("Control+Enter");
  return answer;
}

const shot = (page, name) => page.screenshot({ path: join(shots, `${name}.png`), animations: "disabled" });

async function noSidewaysScroll(page) {
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
  assert.ok(overflow <= 0, `the page is ${overflow}px too wide`);
}

const steps = {
  async "schema and empty states"(page) {
    await page.goto(address);
    await page.getByRole("button", { name: "Preview shipments" }).waitFor();
    await page.getByText("Nothing run yet").waitFor();
    await shot(page, "desktop-empty");
  },
  async "preview fills the grid"(page) {
    await page.getByRole("button", { name: "Preview shipments" }).click();
    await page.getByText("100 rows", { exact: false }).first().waitFor();
    assert.equal(await page.getByRole("columnheader").count(), 6);
  },
  async "join query matches the expected totals"(page) {
    await runWith(page, joined);
    await page.getByRole("gridcell", { name: "Heron Pit" }).waitFor();
    assert.equal(await page.getByRole("row").count(), 6);
    await page.waitForTimeout(400);
    assert.equal(await page.locator(".cm-tooltip-autocomplete").count(), 0);
    await shot(page, "desktop-results");
  },
  async "keyboard moves through the grid"(page) {
    await page.getByRole("grid").focus();
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("ArrowRight");
    assert.equal(await page.locator('[aria-selected="true"][role="gridcell"]').getAttribute("id"), "cell-1-1");
    await page.keyboard.press("Enter");
    await page.getByRole("dialog").getByText("Row 2, integer").waitFor();
    await page.keyboard.press("Escape");
    await page.getByRole("dialog").waitFor({ state: "detached" });
  },
  async "csv download holds the rows"(page) {
    const waiting = page.waitForEvent("download");
    await page.getByRole("button", { name: "Save as CSV" }).click();
    const content = readFileSync(await (await waiting).path(), "utf8");
    assert.match(content, /^name,loads,tonnes\n/);
    assert.equal(content.trim().split("\n").length, 6);
  },
  async "plan shows pushdown and measurements"(page) {
    await page.getByRole("tab", { name: "Plan" }).click();
    await page.getByRole("heading", { name: "CSV scan" }).first().waitFor();
    await page.locator("dd", { hasText: "d.shipped_on >= '2025-06-01'" }).waitFor();
    await page.getByRole("button", { name: "Run and measure" }).click();
    await page.getByText("in total", { exact: false }).waitFor();
    await shot(page, "desktop-plan");
    await page.getByRole("button", { name: "As written" }).click();
    await page.getByRole("heading", { name: "Filter" }).waitFor();
  },
  async "errors are marked in the editor"(page) {
    const answer = await runWith(page, "SELECT id,\n  tonnnes\nFROM shipments");
    assert.equal(answer.status(), 400);
    await page.getByText('did you mean "tonnes"?').waitFor();
    assert.equal(await page.locator(".cm-lintRange-error").innerText(), "tonnnes");
    await shot(page, "desktop-error");
  },
  async "only the selection runs"(page) {
    await write(page, "SELECT 1 AS first;\nSELECT nope");
    await page.keyboard.press("Shift+Home");
    await page.keyboard.press("Control+Enter");
    await page.getByText("this query has no FROM clause").waitFor();
    assert.equal(await page.locator(".cm-lintRange-error").innerText(), "nope");
  },
  async "completion offers columns"(page) {
    await write(page, "SELECT ton");
    await page.keyboard.press("Backspace");
    await page.keyboard.type("n");
    await page.locator(".cm-tooltip-autocomplete").getByText("tonnes").first().waitFor();
    await page.keyboard.press("Escape");
  },
  async "a slow query can be cancelled"(page) {
    await write(page, "SELECT count(*) FROM shipments a, shipments b, shipments c WHERE a.id + b.id + c.id = -1");
    await page.keyboard.press("Control+Enter");
    await page.getByRole("button", { name: "Cancel" }).click();
    await page.getByText("Query cancelled").waitFor();
  },
  async "empty results say so"(page) {
    await runWith(page, "SELECT id FROM sites WHERE id > 100");
    await page.getByText("No rows matched").waitFor();
  },
  async "history restores a query"(page) {
    await page.getByRole("tab", { name: "History" }).click();
    await page.getByRole("button", { name: /SELECT s\.name/ }).click();
    assert.match(await page.locator(".cm-content").innerText(), /JOIN sites/);
  },
  async "dark theme"(page) {
    await page.getByRole("button", { name: "Use the dark theme" }).click();
    await runWith(page, joined);
    await page.getByRole("tab", { name: "Results" }).click();
    await page.getByRole("gridcell", { name: "Heron Pit" }).waitFor();
    await shot(page, "desktop-dark");
    await page.getByRole("button", { name: "Use the light theme" }).click();
    await noSidewaysScroll(page);
  },
  async "phone layout"(page) {
    await page.setViewportSize({ width: 390, height: 844 });
    await noSidewaysScroll(page);
    await write(page, joined);
    await page.waitForTimeout(400);
    await page.getByRole("button", { name: "Run", exact: true }).click();
    await page.waitForTimeout(400);
    assert.equal(await page.locator(".cm-tooltip-autocomplete").count(), 0);
    await shot(page, "phone-results");
    await page.getByRole("button", { name: "Tables" }).click();
    await page.getByRole("dialog").getByRole("button", { name: "Preview inspections" }).waitFor();
    await shot(page, "phone-tables");
    await page.getByRole("dialog").getByRole("button", { name: "Preview inspections" }).click();
    await page.getByRole("columnheader", { name: "readings" }).waitFor();
    await page.getByRole("tab", { name: "Plan" }).click();
    await page.getByRole("heading", { name: "JSONL scan" }).waitFor();
    await noSidewaysScroll(page);
    await shot(page, "phone-plan");
  },
  async "a stopped server is explained"(page, server) {
    const stopped = new Promise((resolve) => server.once("exit", resolve));
    server.kill();
    await stopped;
    await page.getByRole("button", { name: "Run", exact: true }).click();
    await page.getByText("The Quarrydb server is not answering.").first().waitFor();
    await shot(page, "phone-offline");
  },
};

async function main() {
  mkdirSync(shots, { recursive: true });
  const server = await startServer();
  server.removeAllListeners("exit");
  const browser = await chromium.launch({ channel: "msedge", headless: true });
  const complaints = [];
  try {
    const context = await browser.newContext({ viewport: { width: 1360, height: 860 }, colorScheme: "light" });
    const page = await context.newPage();
    page.setDefaultTimeout(8000);
    page.on("pageerror", (error) => complaints.push(String(error)));
    page.on("console", (message) => {
      const expected = /status of 400|ERR_CONNECTION_REFUSED/.test(message.text());
      if (["error", "warning"].includes(message.type()) && !expected) complaints.push(message.text());
    });
    for (const [name, step] of Object.entries(steps)) {
      try {
        await step(page, server);
      } catch (error) {
        await shot(page, "failure");
        throw new Error(`${name}: ${error.message}`, { cause: error });
      }
      process.stdout.write(`ok  ${name}\n`);
    }
    assert.deepEqual(complaints, []);
    process.stdout.write(`${Object.keys(steps).length} steps passed, no browser console problems\n`);
  } finally {
    await browser.close();
    server.kill();
  }
}

await main();
