import { expect, test } from "@playwright/test";
import { gotoDashboardRoute } from "./helpers/dashboardAuth";

test(
  "login and Settings > General Storage remain responsive and the storage health API succeeds",
  async ({ page }) => {
    const startedAt = Date.now();
    const serverErrors: Array<{ url: string; status: number }> = [];

    page.on("response", (response) => {
      const url = response.url();
      if (
        /\/api\/(storage\/health|db-backups|settings\/database)(\?|$)/.test(url) &&
        response.status() >= 500
      ) {
        serverErrors.push({ url, status: response.status() });
      }
    });

    await gotoDashboardRoute(page, "/dashboard/settings/general", {
      timeoutMs: 60_000,
      waitUntil: "domcontentloaded",
    });
    await expect(
      page.getByRole("status").filter({ hasText: "Loading storage tools" })
    ).toHaveCount(0);

    const storageHealth = await page.evaluate(async () => {
      const response = await fetch("/api/storage/health", {
        credentials: "include",
        cache: "no-store",
      });
      return {
        status: response.status,
        body: await response.json().catch(() => null),
      };
    });

    const elapsedMs = Date.now() - startedAt;
    expect(elapsedMs, "login and opening Storage should not take tens of seconds").toBeLessThan(
      30_000
    );
    expect(serverErrors, "Storage-related APIs must not return 5xx").toEqual([]);
    expect(storageHealth.status).toBe(200);
    expect(storageHealth.body?.driver).toBe("sqlite");

    const concurrentStartedAt = Date.now();
    const concurrentStatuses = await page.evaluate(async () => {
      const responses = await Promise.all(
        Array.from({ length: 16 }, () =>
          fetch("/api/storage/health", {
            credentials: "include",
            cache: "no-store",
          })
        )
      );
      return responses.map((response) => response.status);
    });
    const concurrentElapsedMs = Date.now() - concurrentStartedAt;
    expect(concurrentStatuses).toEqual(Array(16).fill(200));
    expect(concurrentElapsedMs, "concurrent Storage health requests should remain responsive").toBeLessThan(
      15_000
    );
  }
);
