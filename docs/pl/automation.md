# Automatyzacja

[README](../../README.md) · [Przewodnik](guide.md) · [English](../en/automation.md)

Polecenie `plikret` korzysta z tych samych profili, sejfu i reguł co okno programu. Każde polecenie ma opis w `--help`.

## Podstawy

```
plikret sites add sklep --protocol sftp --host example.com --user deploy --auth key --key C:\klucze\id_ed25519 --env test
plikret trust add sklep --fingerprint SHA256:...
plikret put dist\ sklep:/var/www/sklep --dry-run
plikret put dist\ sklep:/var/www/sklep --existing newer --verify
plikret copy stary:/var/www/pliki nowy:/var/www/pliki
```

Miejsce na serwerze zapisujesz jako `profil:ścieżka`.

| Polecenia | Zakres |
|:--|:--|
| `sites`, `trust`, `vault` | profile, zaufane serwery, sejf haseł |
| `ls`, `get`, `put`, `copy`, `diff` | praca z plikami |
| `projects`, `plan`, `show`, `apply`, `report`, `restore` | wdrożenia i przywracanie |
| `consent`, `jobs`, `history` | plany czekające na zgodę, przerwane transfery, dziennik |
| `import`, `export` | przenoszenie profili |
| `config`, `update`, `mcp` | ustawienia, aktualizacje, serwer dla agentów |

## Wdrożenie z planem

```
plikret projects add Sklep C:\projekty\sklep --template laravel
plikret projects target Sklep test sklep /var/www/sklep
plikret plan --project Sklep --target test --out plan.json
plikret show --plan plan.json
plikret apply --plan plan.json
```

Plan zapisuje stan plików z chwili porównania. Jeśli plik na serwerze się zmieni, `apply` zgłosi konflikt.

## Skrypty

`--json` zwraca wynik w formacie JSON, a `--non-interactive` wyłącza pytania. Zastąpienie plików poza PROD wymaga wtedy `--replace` albo reguły `--existing`. Zapis na PROD i usuwanie wymagają człowieka przy terminalu lub w oknie programu.

| Kod | Znaczenie |
|:--|:--|
| 0 | wykonano |
| 1 | błąd wewnętrzny lub dysku |
| 2 | błędne polecenie lub dane |
| 3 | błąd połączenia, logowania lub tożsamości serwera |
| 4 | konflikt |
| 5 | potrzebna decyzja człowieka |
| 6 | wykonano częściowo |
| 7 | niezgodna zawartość po transferze |
| 8 | anulowano |

## Agenci (MCP)

```
claude mcp add plikret -- "D:\Program Files\Plikret\plikret.exe" mcp
plikret sites agent sklep plan
```

Dostęp nadajesz osobno każdemu profilowi:

| Dostęp | Co może agent |
|:--|:--|
| `none` | nie widzi profilu (domyślnie) |
| `read` | przegląda katalogi, czyta i pobiera pliki |
| `plan` | dodatkowo przygotowuje plany wysłania, wdrożenia i przywrócenia |

Agent nie dostaje haseł ani terminala, a pliki, które mogą zawierać sekrety, są pomijane. Plan zatwierdzasz w widoku **Zgody** albo poleceniem `plikret consent approve`.

Agent, który obsługuje interaktywny terminal na Twoim koncie Windows, mógłby wpisać tę zgodę sam. Nie zostawiaj go bez nadzoru.
