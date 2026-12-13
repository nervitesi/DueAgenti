// Il minimo per installare la pagina: tiene la pagina e le sue parti per aprirla anche quando il
// computer non risponde, e non tiene mai i dati (/api).
'use strict';

const CACHE = 'dueagenti-v{{version}}';
const PARTI = ['/', '/app.css', '/app.js', '/compose.js', '/manifest.webmanifest', '/icona-192.png', '/icona-512.png'];

self.addEventListener('install', (evento) => {
  evento.waitUntil(caches.open(CACHE).then((cache) => cache.addAll(PARTI)).then(() => self.skipWaiting()));
});

self.addEventListener('activate', (evento) => {
  evento.waitUntil(
    caches.keys()
      .then((nomi) => Promise.all(nomi.filter((nome) => nome !== CACHE).map((nome) => caches.delete(nome))))
      .then(() => self.clients.claim())
  );
});

self.addEventListener('fetch', (evento) => {
  const url = new URL(evento.request.url);
  if (evento.request.method !== 'GET' || url.origin !== location.origin || url.pathname.startsWith('/api/')) return;
  // Prima la rete, così una nuova versione arriva subito; la copia serve quando manca il collegamento.
  evento.respondWith(
    fetch(evento.request)
      .then((risposta) => {
        const copia = risposta.clone();
        caches.open(CACHE).then((cache) => cache.put(evento.request, copia));
        return risposta;
      })
      .catch(() => caches.match(evento.request).then((copia) => copia || caches.match('/')))
  );
});
