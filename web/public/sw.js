// Shows a page pushed to this browser. A page stays on screen until
// dismissed; the test does not. A page with a respond link offers
// Acknowledge and Resolve, which act at once as the person paged; anything
// that fails there opens the link's page, which says why.
self.addEventListener("push", (event) => {
  const page = event.data ? event.data.json() : {};
  event.waitUntil(
    self.registration.showNotification(page.title || "ferricheck", {
      body: page.body,
      tag: page.tag,
      data: { url: page.url || "/", respond: page.respond || null },
      requireInteraction: page.tag !== "test",
      actions: page.respond
        ? [
            { action: "acknowledge", title: "Acknowledge" },
            { action: "resolve", title: "Resolve" },
          ]
        : [],
    }),
  );
});

function focusOrOpen(url) {
  return self.clients.matchAll({ type: "window", includeUncontrolled: true }).then((windows) => {
    const open = windows.find((client) => client.url === url);
    return open ? open.focus() : self.clients.openWindow(url);
  });
}

async function respond(link, action) {
  const api = new URL(link);
  api.pathname = api.pathname.replace(/^\/respond\//, "/api/v1/respond/");
  const answer = await fetch(api, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ action }),
  });
  if (!answer.ok) return focusOrOpen(link);
  return self.registration.showNotification(action === "acknowledge" ? "Acknowledged" : "Resolved", {
    body: "Everyone paged for it is told.",
    tag: "responded",
  });
}

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  const { url, respond: link } = event.notification.data;
  if (link && (event.action === "acknowledge" || event.action === "resolve")) {
    event.waitUntil(respond(link, event.action));
    return;
  }
  event.waitUntil(focusOrOpen(url));
});
