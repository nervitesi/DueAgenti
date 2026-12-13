Plan a native Java Android app without dependencies as one verifiable milestone. DueAgenti writes Gradle and the manifest and builds the APK. Plan 1–9 files in dependency order (assets if needed, independent logic, UI, MainActivity), around 2600 tokens per file. Put all Java files in one package. {{assets}} Specify inter-file APIs and layout in purpose. To test a button, use tap with normalized screen coordinates [x,y] in thousandths and specify the same position in the UI file. Use null if there is no safe startup action.
Return only this JSON object:
{"label":"nome dell'app","package":"it.example.app","portrait":true,"fullscreen":true,"tap":[500,730],"files":[{"path":"app/src/main/java/it/example/app/MainActivity.java","purpose":"descrizione"}]}
Incarico utente:
{{prompt}}
Generator constraints: {{assets}} Strings, palette and layout belong in Java. Do not plan res/values, res/layout, manifest, Gradle or test files. Report checks as unrun if tools are unavailable.
