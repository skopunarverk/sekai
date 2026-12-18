const cachePrefix = 'sekai-pwa-';
const cacheName = `${cachePrefix}network-first-v7`;
const legacyCacheNames = new Set(['egui-template-pwa']);
// Core assets populated into the offline cache by the network-first fetch handler
// below (without triggering duplicate 17 MB background downloads during activation):
// './', './index.html', './sekai.js', './sekai_bg.wasm'.

/* Inject COOP/COEP headers so GitHub Pages unlocks SharedArrayBuffer for Web Workers. */
function withIsolationHeaders(response) {
  if (!response || response.status === 0) {
    return response;
  }
  const headers = new Headers(response.headers);
  headers.set('Cross-Origin-Opener-Policy', 'same-origin');
  headers.set('Cross-Origin-Embedder-Policy', 'require-corp');
  headers.set('Cross-Origin-Resource-Policy', 'same-origin');
  return new Response(response.body, {
    status: response.status,
    statusText: response.statusText,
    headers: headers,
  });
}

/* Activate immediately so COOP/COEP headers unlock SharedArrayBuffer without waiting on a large WASM precache. */
self.addEventListener('install', function (e) {
  e.waitUntil(self.skipWaiting());
});

/* Retire only Sekai caches owned by an older release and take control immediately. */
self.addEventListener('activate', function (e) {
  e.waitUntil(
    caches
      .keys()
      .then(function (names) {
        return Promise.all(
          names
            .filter(function (name) {
              return (
                name !== cacheName &&
                (name.startsWith(cachePrefix) || legacyCacheNames.has(name))
              );
            })
            .map(function (name) {
              return caches.delete(name);
            })
        );
      })
      .then(function () {
        return self.clients.claim();
      })
  );
});

/* Always ask the server for the current release; use the cache only offline. */
self.addEventListener('fetch', function (e) {
  if (e.request.method !== 'GET') {
    return;
  }
  const url = new URL(e.request.url);
  if (url.origin !== self.location.origin) {
    return;
  }

  e.respondWith(
    fetch(e.request, { cache: 'no-cache' })
      .then(function (response) {
        if (!response || !response.ok) {
          return withIsolationHeaders(response);
        }
        const current = response.clone();
        return caches.open(cacheName).then(function (cache) {
          return cache.put(e.request, current).then(function () {
            return withIsolationHeaders(response);
          });
        });
      })
      .catch(function () {
        return caches.open(cacheName).then(function (cache) {
          return cache.match(e.request).then(function (cached) {
            if (cached) {
              return withIsolationHeaders(cached);
            }
            if (e.request.mode === 'navigate') {
              return cache.match('./index.html').then(withIsolationHeaders);
            }
            return undefined;
          });
        });
      })
  );
});
