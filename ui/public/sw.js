// Nyx Agent PWA shell cache (0.1951).
// Caches only static shell assets (never /remote/v1/*, /node/v1/*, or pairing codes).
const SHELL_CACHE = "nyx-pwa-shell-v1";
const PRECACHE_URLS = [
  "/manifest.webmanifest",
  "/icons/app-icon.svg",
  "/icons/icon-192.png",
  "/icons/icon-512.png",
  "/icons/apple-touch-icon.png",
];

self.addEventListener("install", (event) => {
  event.waitUntil(
    caches
      .open(SHELL_CACHE)
      .then((cache) =>
        Promise.allSettled(
          PRECACHE_URLS.map((url) => cache.add(new Request(url, { cache: "reload" }))),
        ),
      )
      .then(() => self.skipWaiting()),
  );
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) =>
        Promise.all(
          keys
            .filter((key) => key.startsWith("nyx-pwa-shell-") && key !== SHELL_CACHE)
            .map((key) => caches.delete(key)),
        ),
      )
      .then(() => self.clients.claim()),
  );
});

function isStaticShellAsset(url) {
  if (url.origin !== self.location.origin) return false;
  if (url.pathname.startsWith("/remote/v1/") || url.pathname.startsWith("/node/v1/")) return false;
  return (
    url.pathname === "/manifest.webmanifest" ||
    url.pathname.startsWith("/assets/") ||
    url.pathname.startsWith("/icons/") ||
    url.pathname.startsWith("/fonts/") ||
    url.pathname.startsWith("/emoji3d/")
  );
}

self.addEventListener("fetch", (event) => {
  const { request } = event;
  if (request.method !== "GET") return;
  const url = new URL(request.url);
  if (url.origin !== self.location.origin) return;
  if (url.pathname.startsWith("/remote/v1/") || url.pathname.startsWith("/node/v1/")) return;

  if (request.mode === "navigate") {
    // Keep navigation network-first so the pairing screen and version stay fresh,
    // falling back to the cached root shell (stripped of any URL hash) when offline.
    const rootKey = new Request(`${self.location.origin}/`);
    event.respondWith(
      fetch(request)
        .then((response) => {
          if (response.ok && response.type === "basic") {
            const copy = response.clone();
            void caches.open(SHELL_CACHE).then((cache) => cache.put(rootKey, copy));
          }
          return response;
        })
        .catch(() => caches.match(rootKey).then((cached) => cached || Response.error())),
    );
    return;
  }

  if (!isStaticShellAsset(url)) return;

  event.respondWith(
    caches.match(request).then((cached) => {
      if (cached) return cached;
      return fetch(request).then((response) => {
        if (response.ok && response.type === "basic") {
          const copy = response.clone();
          void caches.open(SHELL_CACHE).then((cache) => cache.put(request, copy));
        }
        return response;
      });
    }),
  );
});

// Focus or open the phone companion at the Needs-you inbox / run when a notification is tapped.
self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  const target = (event.notification.data && event.notification.data.url) || "/";
  event.waitUntil(
    self.clients.matchAll({ type: "window", includeUncontrolled: true }).then((list) => {
      for (const client of list) {
        if ("focus" in client) {
          client.focus();
          if ("navigate" in client && typeof target === "string") {
            return client.navigate(target).catch(() => client);
          }
          return client;
        }
      }
      if (self.clients.openWindow) {
        return self.clients.openWindow(target);
      }
      return undefined;
    }),
  );
});
