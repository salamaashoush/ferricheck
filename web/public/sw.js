// Shows a page pushed to this browser and opens the incident when it is
// clicked. A page stays on screen until dismissed; the test does not.
self.addEventListener("push", (event) => {
  const page = event.data ? event.data.json() : {};
  event.waitUntil(
    self.registration.showNotification(page.title || "ferricheck", {
      body: page.body,
      tag: page.tag,
      data: { url: page.url || "/" },
      requireInteraction: page.tag !== "test",
    }),
  );
});

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  const url = event.notification.data.url;
  event.waitUntil(
    self.clients.matchAll({ type: "window", includeUncontrolled: true }).then((windows) => {
      const open = windows.find((client) => client.url === url);
      return open ? open.focus() : self.clients.openWindow(url);
    }),
  );
});
