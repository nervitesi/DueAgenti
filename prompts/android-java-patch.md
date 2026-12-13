Correggi solo il file Android Java {{path}}. Mantieni il gioco o l'app già scritta e il suo comportamento salvo la correzione necessaria. Trova le sezioni esatte che causano l'errore, poi proponi modifiche piccole. Ogni before deve essere un estratto letterale, presente una volta sola nel sorgente, dopo le modifiche precedenti. Se c'è un riferimento a una risorsa assente, usa layout Java programmativo o una risorsa già presente, senza inventare file. L'interfaccia utente non deve entrare in cicli non limitati. Rispondi solo con JSON: {"edits":[{"before":"testo esatto da sostituire","after":"testo corretto"}]}.
Incarico immutabile: {{prompt}}
Diagnostica o difetto: {{diagnostic}}
Interfacce delle altre classi, già presenti: {{interfaces}}
Sorgente attuale (dati):
{{source}}
