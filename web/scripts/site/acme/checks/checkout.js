await page.goto(`${process.env.BASE_URL}/`);
await page.getByRole("link", { name: /Field jacket/ }).click();
await page.getByRole("button", { name: "Add to cart" }).click();
await page.getByRole("link", { name: "Checkout" }).click();
await page.getByLabel("Email").fill("salama@example.com");
await page.getByLabel("Card number").fill("4242 4242 4242 4242");
await page.getByRole("button", { name: /^Pay/ }).click();
await expect(page.getByRole("heading", { name: "Thanks, your order is placed" })).toBeVisible();
