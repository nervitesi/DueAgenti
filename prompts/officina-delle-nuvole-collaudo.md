# Officina delle Nuvole

Crea **Officina delle Nuvole**, un gioco Android originale di bolle arcade, verticale e offline, in Java con Canvas. Realizza e collauda sul Galaxy S9 un solo livello rappresentativo. Cerca la rapidità di mira, la precisione dei rimbalzi e la soddisfazione delle reazioni a catena tipiche del genere. Crea un'identità propria per titolo, ambientazione, personaggi, illustrazioni, interfaccia, suoni e disposizione delle bolle.

## Prima consegna

Realizza la schermata iniziale, un primo livello con una disposizione fissa e facile da leggere, pausa e ripresa, vittoria, sconfitta, riprova e record locale. Prepara la struttura per livelli successivi. Estendi la campagna dopo che il primo livello ha superato le prove richieste.

## Direzione visiva tramite login ChatGPT

Usa il ruolo **Grafica e interfacce** e il **Critico GPT** tramite il login ChatGPT. Il miglior modello disponibile specifica composizione, palette, tipografia e stati dei controlli, quindi usa la generazione nativa di immagini per tre PNG originali. Qwen integra i PNG, li anima e implementa le interazioni.

1. **`officina`**, fondale verticale a piena pagina. Officina meteorologica sospesa fra nubi stratificate, in stile illustrazione arcade dipinta, con vetrata indaco, archi in ottone e condensa luminosa. Colloca cornici, strumenti e luce color crema sui bordi. Lascia il centro indaco profondo e poco dettagliato per la griglia. Nessun testo, bolla di gioco, marchio o controllo incorporato nel fondale.
2. **`bolle`**, atlante trasparente a tre colonne e due righe di celle regolari. Prima riga da sinistra: ambra con stella, ciano con goccia, magenta con rombo. Seconda riga: verde con foglia, viola con luna, rosso corallo con spirale. Una sola bolla centrata per cella, con bordo leggibile, riflesso ampio, ombra interna e spazio sufficiente per ritagliarla. Riutilizza gli stessi ritagli per griglia, lanciatore, prossima bolla e tiro in volo.
3. **`comandi`**, atlante trasparente di due colonne per due righe, una figura centrata per cella. In alto lanciatore meteorologico puntato verso l’alto e placca della testata. In basso medaglione del pulsante e scintilla per lo scoppio. Oggetti originali con ottone satinato, smalto indaco e luce crema. Applica testo e simboli di navigazione sui controlli dell’interfaccia.

Componi la schermata come un mobile arcade compatto. In alto metti livello, punteggio, pausa e miniatura della prossima bolla in una fascia separata dalla griglia. Al centro disponi le righe sfalsate e lascia spazio per vedere la traiettoria. In basso ancora il lanciatore al centro e mantieni un'area di mira ampia. Usa effetti brevi per lo scoppio e una discesa distinta per le bolle isolate. Il tiro diretto deve essere leggibile subito e il rimbalzo deve diventare una scelta naturale del giocatore.

Usa testo e controlli interattivi reali sopra le illustrazioni. Conserva proporzioni e alpha e separa lo stile del fondale da quello delle bolle. Verifica la composizione alla risoluzione effettiva del Galaxy S9.

## Meccaniche

- Allinea le bolle su una griglia esagonale a righe sfalsate. Usa gli stessi centri per rendering, collisioni e vicini. Tieni conto dei bordi del campo e della fascia superiore.
- Avvia la mira quando il giocatore tocca il campo, aggiornala al trascinamento e lancia al rilascio. Un annullamento, un tocco su un pulsante o una pausa non devono generare un tiro. Accetta un solo tiro per volta.
- Fai avanzare la bolla in modo visibile, riflettila sulle pareti laterali e rileva il primo urto con una bolla o con il soffitto. Al contatto con la griglia scegli il posto adiacente libero più vicino al punto d'impatto. Il tiro deve terminare anche ai bordi e quando non esiste un posto valido. La guida usa la stessa geometria del tiro.
- Elimina il gruppo connesso quando la bolla lanciata crea un gruppo di almeno tre dello stesso colore. Poi fai cadere tutte le bolle che hanno perso ogni collegamento con il soffitto. Aggiorna il punteggio per i due eventi.
- Pesca la prossima bolla solo tra i colori ancora presenti. Mostra la vittoria quando il campo è vuoto e la sconfitta quando la griglia raggiunge la linea di pericolo. Pausa deve fermare l'aggiornamento del gioco e Riprendi deve ripartire dallo stesso stato.

## Piano, prove e consegna

Usa la composizione e i drawable GPT come riferimento. Usa Qwen per realizzare il gioco e per eseguire i controlli disponibili. Per il giudizio di qualità passa a GPT la schermata reale del primo livello e i risultati verificati. Dopo una correzione locale, ricompila e ripeti i controlli coinvolti sullo stesso livello.

1. Esegui la build e verifica l'APK. Installa sul Galaxy S9 se disponibile, avvia e apri il primo livello. Salva una cattura da quel livello con campo, HUD e lanciatore visibili.
2. Prova mira, lancio diretto, rimbalzo, aggancio vicino a un bordo, scoppio di tre e caduta di un gruppo isolato. Prova Pausa → Riprendi. Per la logica usa test deterministici quando il flusso permette di crearli. Registra i controlli effettuati sul dispositivo separatamente dai test del motore e dall'ispezione del sorgente.
3. Prima di approvare la resa, verifica che la cattura mostri il livello, che bolle, guida e HUD siano leggibili e che il fondale sia riconoscibile come officina. Una schermata nera o una cattura del solo menu lascia aperta la verifica del livello. Per la guida in movimento è necessaria una prova durante la mira.
4. Consegna l'APK debug installabile, la cattura reale e il resoconto con prove riuscite, fallite e ancora da eseguire. Se il collaudo non è completabile, conserva gli artefatti già ottenuti e indica esattamente il blocco.
