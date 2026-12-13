$ErrorActionPreference = 'Stop'
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    node --test tests/phone-compose.test.cjs
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    foreach ($path in @('src/phone/app.js','src/phone/compose.js','src/phone/sw.js')) {
        node --check $path
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }
} finally { Pop-Location }
