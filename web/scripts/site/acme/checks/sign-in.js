await page.goto(`${process.env.BASE_URL}/login`);
await page.getByLabel("Email").fill("salama@example.com");
await page.getByLabel("Password").fill("correct horse battery");
await page.getByRole("button", { name: "Sign in" }).click();
await expect(page.getByRole("heading", { name: "Your account" })).toBeVisible();
