import { INVITATION_SECONDS, mailUrl } from "./stack";
import { expect, open, ready, signUp, test, unique } from "./support";

test("an invitation link says whether it is valid, expired or no invitation at all", async ({
  page,
  browser,
  baseURL,
}) => {
  test.setTimeout((INVITATION_SECONDS + 90) * 1000);
  const org = await signUp(page, "Invites");
  const email = `jordan-${unique()}@example.com`;
  const invited = await page.request.post(`/api/v1/orgs/${org}/invitations`, {
    headers: { origin: new URL(page.url()).origin },
    data: { email, role: "member" },
  });
  expect(invited.status()).toBe(201);
  // The link only travels by email, which the stack's mail sink keeps.
  let link = "";
  await expect
    .poll(async () => {
      const messages = (await (await page.request.get(`${mailUrl}/messages?to=${email}`)).json()) as {
        text: string;
      }[];
      link = messages.at(-1)?.text.match(/\/invite\?token=fci_[\w-]+/)?.[0] ?? "";
      return link;
    })
    .toMatch(/^\/invite\?token=fci_/);

  const guest = await browser.newContext({ baseURL });
  const invitee = await guest.newPage();
  await invitee.goto(link);
  await ready(invitee);
  await expect(invitee.getByRole("heading", { level: 1, name: /^Join Invites \d+$/ })).toBeVisible();
  await expect(
    invitee.getByText(/^Salama invited you to join as a member\. The invitation is open until/),
  ).toBeVisible();
  await expect(invitee.getByRole("link", { name: "Create an account" })).toHaveAttribute("href", /invitation=fci_/);

  await invitee.goto(`${link}x`);
  await ready(invitee);
  await expect(invitee.getByRole("heading", { level: 1, name: "This invitation link does not work" })).toBeVisible();
  await expect(invitee.getByText("Ask whoever invited you to send a new one")).toBeVisible();
  await expect(invitee.getByText(/Invites \d+/)).toHaveCount(0);

  await open(page, `/${org}/settings/members`);
  await expect(page.getByRole("table", { name: "Pending invitations" }).getByText(email)).toBeVisible();

  // The stack keeps an invitation open for INVITATION_SECONDS, so this one
  // really runs out.
  const token = link.split("token=")[1]!;
  await expect
    .poll(
      async () => {
        const lookup = await invitee.request.get(`/api/v1/invitations/lookup?token=${token}`);
        return ((await lookup.json()) as { state: string }).state;
      },
      { timeout: (INVITATION_SECONDS + 30) * 1000, intervals: [2000] },
    )
    .toBe("expired");
  await invitee.goto(link);
  await ready(invitee);
  await expect(invitee.getByRole("heading", { level: 1, name: "This invitation has expired" })).toBeVisible();
  await expect(
    invitee.getByText(
      /^Salama invited you to join Invites \d+ as a member\. The invitation ran out on \w{3} \d{1,2}, \d{4}\.$/,
    ),
  ).toBeVisible();
  await expect(invitee.getByText("Ask Salama to send a new one")).toBeVisible();
  await expect(invitee.getByRole("link", { name: "Create an account" })).toHaveCount(0);
  await guest.close();

  await open(page, `/${org}/settings/members`);
  await expect(page.getByRole("table", { name: "Pending invitations" }).getByText(email)).toHaveCount(0);
});
