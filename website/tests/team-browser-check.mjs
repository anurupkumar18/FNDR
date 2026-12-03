import assert from "node:assert/strict";
import { chromium, expect } from "@playwright/test";

const browser = await chromium.launch({ channel: "chrome", headless: true });
try {
  const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
  await page.goto(process.env.FNDR_SITE_URL ?? "http://127.0.0.1:5193/team.html");
  for (const name of ["Anurup Kumar", "Minh Le", "Felipe Marin", "Kunj Rathod"]) {
    const card = page.getByRole("button", { name: new RegExp(name) });
    await card.focus();
    await page.keyboard.press("Enter");
    const dialog = page.getByRole("dialog", { name });
    await expect(dialog).toBeVisible();
    await expect(dialog.getByText("What they worked on")).toBeVisible();
    for (const link of ["LinkedIn", "GitHub", "Email"]) await expect(dialog.getByRole("link", { name: link })).toHaveAttribute("href", /^(https:\/\/|mailto:)/);
    const frames = await dialog.locator(".team-dialog-card").evaluate((node) => node.getAnimations().flatMap((animation) => animation.effect.getKeyframes()));
    assert.ok(frames.some((frame) => frame.transform?.includes("translate(")), "profile should fly from the portrait");
    await page.keyboard.press("Escape");
    await expect(dialog).toBeHidden();
    await expect(card).toBeFocused();
  }
  await page.emulateMedia({ reducedMotion: "reduce" });
  assert.equal(await page.locator(".team-photo.portrait").first().evaluate((node) => getComputedStyle(node).animationName), "none");
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  for (const width of [1440, 390, 320]) {
    await page.setViewportSize({ width, height: 844 });
    for (const [person, phrase] of [["Felipe Marin", "FamilySearch"], ["Anurup Kumar", "Zions Bancorporation"], ["Kunj Rathod", "Video Mind Palace"], ["Minh Le", "persistent vector search"]]) {
      const card = page.getByRole("button", { name: person, exact: true });
      await card.click();
      const profile = page.getByRole("dialog", { name: person });
      const bio = profile.locator(".team-bio");
      if (phrase) {
        await expect(bio).toBeVisible();
        await expect(bio).toContainText(phrase);
        if (person === "Minh Le") {
          await expect(bio).not.toContainText("founding engineer");
          await expect(bio.getByRole("link", { name: "Explore Minh's portfolio" })).toHaveAttribute("href", "https://minhanhle.vercel.app");
        }
        assert.equal(await bio.evaluate(node => getComputedStyle(node).animationName), "none");
        const cardBox = await profile.locator(".team-dialog-card").boundingBox();
        const bioBox = await bio.boundingBox();
        assert.ok(width > 680 ? bioBox.x >= cardBox.x + cardBox.width : bioBox.y >= cardBox.y + cardBox.height, "bio sits beside the card or below it on mobile");
      } else {
        await expect(bio).toBeHidden();
        await expect(profile).not.toContainText("Video Mind Palace");
      }
      assert.ok(await profile.evaluate(node => node.scrollWidth <= node.clientWidth + 1), "profile must not overflow horizontally");
      await profile.getByRole("button", { name: "Close profile" }).click();
      await expect(card).toBeFocused();
    }
  }
  await page.emulateMedia({ reducedMotion: "no-preference" });
  await page.getByRole("button", { name: "Kunj Rathod", exact: true }).focus();
  await page.keyboard.press("Enter");
  await expect(page.locator(".team-bio")).toHaveCSS("animation-name", "team-bio-reveal");
  await page.keyboard.press("Escape");
  console.log("PASS: team profiles open, close with Escape, restore focus, and respect reduced motion on mobile");
} finally {
  await browser.close();
}
