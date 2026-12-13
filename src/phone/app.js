// DueAgenti sul telefono: segue la chat di un gruppo e scrive al gruppo. Scritto a mano, senza
// librerie. Il gettone dell'abbinamento resta nel browser e va solo nell'intestazione Authorization.
'use strict';

const $ = (id) => document.getElementById(id);
const CHIAVE = 'dueagenti-gettone';
const LUNGO = 500;
const RIGHE = 8;

let gettone = localStorage.getItem(CHIAVE);
let corrente = null;
let voci = new Map();
let ultimo = 0;
let primo = null;
let timer = null;
let stato = null;
let caricamento = 0;
const outbox = new DueAgentiCompose.Pending();
let routingStamp = null;
let routingJob = null;

function avviso(testo) {
  const el = $('avviso');
  el.textContent = testo;
  el.hidden = false;
  clearTimeout(avviso.t);
  avviso.t = setTimeout(() => { el.hidden = true; }, 4000);
}

async function api(percorso, corpo) {
  const opzioni = { cache: 'no-store', headers: {} };
  if (gettone) opzioni.headers.Authorization = 'Bearer ' + gettone;
  if (corpo !== undefined) {
    opzioni.method = 'POST';
    opzioni.headers['Content-Type'] = 'application/json';
    opzioni.body = JSON.stringify(corpo);
  }
  const risposta = await fetch(percorso, opzioni);
  const dati = await risposta.json().catch(() => ({}));
  if (risposta.status === 401 && percorso !== '/api/abbina') {
    scollegato();
    throw new Error('Telefono non abbinato');
  }
  if (!risposta.ok) throw new Error(dati.errore || 'Errore ' + risposta.status);
  return dati;
}

function scollegato() {
  gettone = null;
  localStorage.removeItem(CHIAVE);
  fermaTimer();
  if (location.hash) history.replaceState(null, '', location.pathname);
  vista('abbina');
}

function vista(nome) {
  for (const id of ['abbina', 'elenco', 'chat']) $(id).hidden = id !== nome;
  $('indietro').hidden = nome !== 'chat';
  $('dettagli').hidden = nome !== 'chat';
  $('partecipanti').hidden = true;
  $('dettagli').setAttribute('aria-expanded', 'false');
  if (nome !== 'chat') {
    $('titolo').textContent = 'DueAgenti';
    $('sottotitolo').textContent = nome === 'elenco' ? 'Riunioni e incarichi' : '';
  }
}

function fermaTimer() {
  clearTimeout(timer);
  timer = null;
}

function quando(ms) {
  const data = new Date(ms);
  const ora = data.toLocaleTimeString('it-IT', { hour: '2-digit', minute: '2-digit' });
  if (data.toDateString() === new Date().toDateString()) return ora;
  return data.toLocaleDateString('it-IT', { day: '2-digit', month: '2-digit' }) + ' ' + ora;
}

function fa(ms) {
  const minuti = Math.floor((Date.now() - ms) / 60000);
  if (minuti < 1) return 'adesso';
  if (minuti < 60) return minuti + ' min fa';
  if (minuti < 1440) return Math.floor(minuti / 60) + ' h fa';
  return quando(ms);
}

function el(tag, classe, testo) {
  const nodo = document.createElement(tag);
  if (classe) nodo.className = classe;
  if (testo !== undefined) nodo.textContent = testo;
  return nodo;
}

// ---- Abbinamento ----

function nomePredefinito() {
  const modello = /Android [\d.]+; ([^;)]+)/.exec(navigator.userAgent);
  return modello && modello[1] !== 'K' ? modello[1].trim() : 'Telefono Android';
}

$('modulo-abbina').addEventListener('submit', async (evento) => {
  evento.preventDefault();
  const pulsante = evento.target.querySelector('button');
  pulsante.disabled = true;
  $('errore-abbina').textContent = '';
  try {
    const dati = await api('/api/abbina', {
      codice: $('codice').value,
      nome: $('nome').value.trim() || nomePredefinito(),
    });
    gettone = dati.gettone;
    localStorage.setItem(CHIAVE, gettone);
    $('codice').value = '';
    apri();
  } catch (errore) {
    $('errore-abbina').textContent = errore.message;
  } finally {
    pulsante.disabled = false;
  }
});

$('esci').addEventListener('click', async () => {
  if (!confirm('Scollegare questo telefono? Per rivedere la chat servirà un nuovo codice.')) return;
  try { await api('/api/esci', {}); } catch (_) { /* scollegato comunque */ }
  scollegato();
});

// ---- Elenco delle riunioni ----

async function elenco() {
  vista('elenco');
  fermaTimer();
  try {
    const dati = await api('/api/riunioni');
    const lista = $('riunioni');
    lista.replaceChildren();
    $('vuoto').hidden = dati.riunioni.length > 0;
    for (const r of dati.riunioni) {
      const voce = el('li');
      voce.append(el('div', 'titolo-riunione', r.titolo || '(senza richiesta)'));
      const riga = el('div', 'riga');
      riga.append(el('span', 'stato ' + r.condizione.replace(' ', '-'), r.condizione), ' ');
      const parti = [r.modo];
      if (r.giro) parti.push(r.giro);
      if (r.cartella) parti.push(r.cartella);
      parti.push(fa(r.ms));
      riga.append(parti.join(' · '));
      voce.append(riga);
      voce.addEventListener('click', () => { location.hash = '#/r/' + encodeURIComponent(r.id); });
      lista.append(voce);
    }
  } catch (errore) {
    if (gettone) avviso(errore.message);
  }
  if (gettone && !location.hash) timer = setTimeout(elenco, 15000);
}

// ---- Chat ----

function accorcia(testo) {
  const prima = testo.split('\n').find((riga) => riga.trim()) || testo;
  return prima.trim().slice(0, 160);
}

function fumetto(v) {
  const nodo = el('div', 'voce' + (v.utente ? ' utente' : '') + (v.errore ? ' errore-voce' : ''));
  if (v.colore) nodo.style.setProperty('--c', v.colore);
  const chi = el('div', 'chi');
  chi.append(el('b', '', v.utente ? 'Tu' : v.chi));
  const dettagli = [];
  if (v.modello) dettagli.push(v.modello);
  dettagli.push(quando(v.ms));
  if (v.a && !v.utente) dettagli.push('→ ' + v.a.split(' · ')[0]);
  chi.append(el('span', '', dettagli.join(' · ')));
  nodo.append(chi);
  if (v.stato === 'in corso') {
    nodo.append(el('div', 'corpo puntini', 'sta lavorando'));
    return nodo;
  }
  const testo = v.testo || '';
  const righe = testo.split('\n').length;
  if (!v.utente && (testo.length > LUNGO || righe > RIGHE)) {
    const piega = el('details');
    piega.append(el('summary', '', accorcia(testo)));
    piega.append(el('div', 'corpo', testo));
    nodo.append(piega);
    nodo.append(el('div', 'lunghezza', testo.length.toLocaleString('it-IT') + ' caratteri'));
  } else {
    nodo.append(el('div', 'corpo', testo));
  }
  return nodo;
}

function inFondo() {
  const s = $('scorre');
  return s.scrollHeight - s.scrollTop - s.clientHeight < 80;
}

function giu() {
  const s = $('scorre');
  s.scrollTop = s.scrollHeight;
  $('nuove').hidden = true;
}

/** Aggiunge le voci: quelle già viste si aggiornano al loro posto, le nuove vanno in fondo. */
function unisci(nuove) {
  const contenitore = $('voci');
  const eraInFondo = inFondo();
  let aggiunte = false;
  for (const v of nuove) {
    const nodo = fumetto(v);
    const vecchia = voci.get(v.seq);
    if (vecchia) {
      if (JSON.stringify(vecchia.v) === JSON.stringify(v)) continue;
      const aperta = vecchia.nodo.querySelector('details[open]');
      if (aperta) { const d = nodo.querySelector('details'); if (d) d.open = true; }
      vecchia.nodo.replaceWith(nodo);
    } else {
      contenitore.append(nodo);
      aggiunte = true;
    }
    voci.set(v.seq, { v, nodo });
    ultimo = Math.max(ultimo, v.seq);
    if (primo === null || v.seq < primo) primo = v.seq;
  }
  if (eraInFondo) giu();
  else if (aggiunte) $('nuove').hidden = false;
}

function mostraStato(s) {
  stato = s;
  $('titolo').textContent = s.titolo || 'Riunione';
  const sotto = $('sottotitolo');
  sotto.replaceChildren();
  const parti = [];
  if (s.giro) parti.push(s.giro.charAt(0).toUpperCase() + s.giro.slice(1));
  else parti.push(s.modo);
  parti.push(s.condizione);
  sotto.append(parti.join(' · '));
  const parla = s.partecipanti.find((p) => p.parla);
  if (parla) {
    sotto.append(' · ');
    const nome = el('span', 'parla', 'parla ' + parla.nome);
    nome.style.color = parla.colore;
    sotto.append(nome, ' (' + parla.modello + ')');
  }
  const pannello = $('partecipanti');
  pannello.replaceChildren();
  for (const p of s.partecipanti) {
    const posto = el('div', 'posto' + (p.parla ? ' parla' : ''));
    posto.style.setProperty('--c', p.colore);
    posto.append(el('b', '', p.nome), ' · ' + p.stato);
    const riga = [p.modello, p.luogo];
    if (p.ragionamento) riga.push('ragionamento ' + p.ragionamento);
    if (p.token) riga.push(p.token + ' token');
    posto.append(el('small', '', riga.join(' · ')));
    pannello.append(posto);
  }
  pannello.append(el('div', 'nota', s.fase + ' · token GPT ' + s.token_gpt + ' · token Mac ' + s.token_mac));
  pannello.append(el('div', 'richiesta', s.richiesta));
  aggiornaDestinazione(s);
  $('scrivi').hidden = !s.scrivibile;
  const chiusa = $('chiusa');
  if (!s.scrivibile) {
    chiusa.textContent = s.condizione === 'conclusa'
      ? 'La riunione è conclusa: il gruppo non legge più i messaggi.'
      : 'Qui si può solo leggere: si scrive a un Gruppo o a una Riunione.';
  } else if (s.condizione !== 'in corso') {
    chiusa.textContent = 'La riunione è ' + s.condizione + ': il gruppo leggerà il messaggio quando riprende.';
  } else {
    chiusa.textContent = '';
  }
  chiusa.hidden = !chiusa.textContent;
}

function aggiornaDestinazione(s) {
  const p = s.piazza;
  $('piazza-routing').hidden = !p;
  if (!p) return;
  const stamp = JSON.stringify([s.id, p.current_thread, p.threads, p.voices]);
  if (stamp === routingStamp) return;
  const sameJob = routingJob === s.id;
  const oldThread = sameJob ? $('piazza-thread').value : '';
  const oldRecipients = sameJob ? Array.from($('piazza-to').selectedOptions).map((o) => o.value) : ['all'];
  $('piazza-thread').replaceChildren();
  for (const t of p.threads || []) {
    const option = el('option', '', t.id + ' · ' + t.title + (t.closed ? ' (chiuso)' : ''));
    option.value = t.id; $('piazza-thread').append(option);
  }
  $('piazza-thread').value = (p.threads || []).some((t) => t.id === oldThread) ? oldThread : p.current_thread || '';
  $('piazza-to').replaceChildren();
  for (const v of [{ id: 'all', label: 'Tutta la stanza', enabled: true }, ...(p.voices || [])]) {
    const option = el('option', '', v.label + (v.enabled ? '' : ' (non attiva)'));
    option.value = v.id; option.selected = oldRecipients.includes(v.id); $('piazza-to').append(option);
  }
  if (!sameJob) { $('piazza-mode').value = 'question'; $('piazza-reply').value = ''; }
  routingStamp = stamp; routingJob = s.id;
}
function contenutoCorrente() {
  const routing = stato?.piazza ? {
    mode: $('piazza-mode').value,
    thread_id: $('piazza-thread').value,
    recipients: Array.from($('piazza-to').selectedOptions).map((o) => o.value),
    reply_to: $('piazza-reply').value.trim(),
  } : null;
  return DueAgentiCompose.payload(corrente, casella.value, routing);
}

async function apriChat(id) {
  fermaTimer();
  corrente = id;
  voci = new Map();
  ultimo = 0;
  primo = null;
  $('voci').replaceChildren();
  $('precedenti').hidden = true;
  $('nuove').hidden = true;
  vista('chat');
  $('titolo').textContent = 'Caricamento…';
  $('sottotitolo').textContent = '';
  const mio = ++caricamento;
  try {
    const dati = await api('/api/chat?job=' + encodeURIComponent(id));
    if (mio !== caricamento) return;
    mostraStato(dati.stato);
    unisci(dati.voci);
    giu();
    $('precedenti').hidden = !dati.precedenti;
  } catch (errore) {
    avviso(errore.message);
  }
  pianifica();
}

function pianifica() {
  fermaTimer();
  if (corrente && document.visibilityState === 'visible') timer = setTimeout(aggiorna, 3000);
}

async function aggiorna() {
  if (!corrente) return;
  const mio = caricamento;
  // Dal primo turno ancora al lavoro, così si vede quando finisce.
  let dopo = ultimo;
  for (const { v } of voci.values()) if (v.stato === 'in corso') dopo = Math.min(dopo, v.seq - 1);
  try {
    const dati = await api('/api/chat?job=' + encodeURIComponent(corrente) + '&dopo=' + dopo);
    if (mio === caricamento) {
      mostraStato(dati.stato);
      unisci(dati.voci);
    }
  } catch (errore) {
    if (gettone) avviso('Collegamento interrotto: ' + errore.message);
  }
  if (mio === caricamento) pianifica();
}

$('precedenti').addEventListener('click', async () => {
  const pulsante = $('precedenti');
  pulsante.disabled = true;
  try {
    const dati = await api('/api/precedenti?job=' + encodeURIComponent(corrente) + '&prima=' + primo);
    const s = $('scorre');
    const altezza = s.scrollHeight;
    const pezzo = document.createDocumentFragment();
    for (const v of dati.voci) {
      if (voci.has(v.seq)) continue;
      const nodo = fumetto(v);
      voci.set(v.seq, { v, nodo });
      pezzo.append(nodo);
      if (primo === null || v.seq < primo) primo = v.seq;
    }
    $('voci').prepend(pezzo);
    s.scrollTop += s.scrollHeight - altezza;
    pulsante.hidden = !dati.precedenti;
  } catch (errore) {
    avviso(errore.message);
  } finally {
    pulsante.disabled = false;
  }
});

$('nuove').addEventListener('click', giu);
$('scorre').addEventListener('scroll', () => { if (inFondo()) $('nuove').hidden = true; });

const casella = $('testo');
function adatta() {
  casella.style.height = 'auto';
  casella.style.height = Math.min(casella.scrollHeight + 2, window.innerHeight * 0.4) + 'px';
}
casella.addEventListener('input', adatta);
casella.addEventListener('focus', () => { if (inFondo()) setTimeout(giu, 300); });

$('scrivi').addEventListener('submit', async (evento) => {
  evento.preventDefault();
  const testo = casella.value.trim();
  if (!testo || !corrente) return;
  const pulsante = $('invia');
  pulsante.disabled = true;
  try {
    const input = contenutoCorrente();
    const message = outbox.prepare(input);
    const receipt = await api('/api/scrivi', message);
    // An older server may return only fatto; do not resend automatically after any error.
    if (!DueAgentiCompose.confirmed(receipt, message)) throw new Error('Ricevuta diversa dalla richiesta inviata');
    outbox.acknowledge(receipt.nonce || message.nonce);
    if (DueAgentiCompose.same(contenutoCorrente(), input)) { casella.value = ''; adatta(); }
    avviso('Invio confermato. Il coordinatore leggerà il messaggio al prossimo turno.');
    if (corrente === input.job) { fermaTimer(); await aggiorna(); giu(); }
  } catch (errore) {
    avviso('Invio non confermato: ' + errore.message + '. Ripeti invariato per recuperare la ricevuta; un testo o destinatario diverso è un nuovo invio.');
  } finally {
    pulsante.disabled = false;
  }
});

$('dettagli').addEventListener('click', () => {
  const pannello = $('partecipanti');
  pannello.hidden = !pannello.hidden;
  $('dettagli').setAttribute('aria-expanded', String(!pannello.hidden));
});
$('intestazione').addEventListener('click', () => { if (corrente && stato) $('dettagli').click(); });
$('indietro').addEventListener('click', () => {
  if (history.length > 1 && location.hash) history.back();
  else location.hash = '';
});

// ---- Navigazione ----

function apri() {
  if (!gettone) { vista('abbina'); return; }
  const percorso = /^#\/r\/(.+)$/.exec(location.hash);
  if (percorso) {
    apriChat(decodeURIComponent(percorso[1]));
  } else {
    corrente = null;
    caricamento++;
    elenco();
  }
}

window.addEventListener('hashchange', apri);
document.addEventListener('visibilitychange', () => {
  if (document.visibilityState !== 'visible') { fermaTimer(); return; }
  if (corrente) aggiorna();
  else if (gettone && !$('elenco').hidden) elenco();
});

// Su Chrome meno recenti la tastiera copre la pagina: l'altezza segue la parte visibile.
if (window.visualViewport) {
  const segui = () => { document.body.style.height = window.visualViewport.height + 'px'; };
  window.visualViewport.addEventListener('resize', segui);
  segui();
}

if ('serviceWorker' in navigator && window.isSecureContext) {
  navigator.serviceWorker.register('/sw.js').catch(() => {});
}

apri();
