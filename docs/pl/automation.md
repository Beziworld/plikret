# Automatyzacja

[README](../../README.md) · [Przewodnik](guide.md) · [Formaty danych](formats.md) · [English](../en/automation.md)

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
| `find`, `size`, `chmod`, `rename`, `pack`, `unpack` | szukanie, rozmiary, uprawnienia, nazwy, archiwa |
| `tunnel`, `link` | tunel SSH, tymczasowe łącze do pliku w S3 |
| `projects`, `plan`, `show`, `apply`, `report`, `restore`, `releases` | wdrożenia, przywracanie, wydania |
| `consent`, `jobs`, `history` | plany czekające na zgodę, przerwane transfery, dziennik |
| `backup`, `sync` | kopia i synchronizacja menedżera serwerów |
| `tasks`, `copies` | zadania o ustalonej porze, zaszyfrowane kopie stron |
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

Polecenia, wydania i sprawdzenie strony ustawiasz przy celu. Katalog wspólny musi istnieć na serwerze przed pierwszym wydaniem.

```
plikret projects steps Sklep test --releases true --keep-releases 5 --shared storage --after "php artisan migrate --force" --check https://test.example.com --check-text Sklep
plikret plan --project Sklep --target test --commits v1.0..HEAD --out plan.json
plikret releases return --project Sklep --target test
plikret projects save Sklep
plikret projects load C:\projekty\sklep
```

## Skrypty

`--json` zwraca wynik w formacie JSON, a `--non-interactive` wyłącza pytania. Zastąpienie plików poza PROD wymaga wtedy `--replace` albo reguły `--existing`. `--replace` zatwierdza też polecenia wdrożenia. Zapis na PROD i usuwanie wymagają człowieka przy terminalu lub w oknie programu.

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
| 9 | pliki wysłano, ale polecenie lub sprawdzenie strony się nie powiodło |

## Kopia i synchronizacja

```
plikret backup save D:\kopie\plikret.copy
plikret backup load D:\kopie\plikret.copy --dry-run
plikret sync on "C:\Users\me\Google Drive\Plikret" --name laptop
plikret sync run --json
```

Hasło kopii program czyta z terminala albo ze standardowego wejścia z opcją `--stdin`. Zmianę lub usunięcie istniejących pozycji przy wczytywaniu potwierdza `--overwrite`. Gdy pozycję zmieniono na dwóch komputerach, wybierasz wersję: `plikret sync choose <pozycja> mine` albo `theirs`. Pozycje z nowszej wersji programu, których ta nie potrafi użyć, są pomijane i wymienione w `skipped`.

## Zadania i kopie stron

```
plikret tasks add noc --from sklep:/var/www/sklep --archive D:\kopie --database mysql://sklep@localhost/sklep --at 03:30 --days 1-5 --keep 14
plikret tasks run noc
plikret copies list noc
plikret copies check noc
plikret copies restore noc C:\odtworzone
```

Zadania uruchamia działające okno programu, także w tle. Bez okna użyj Harmonogramu zadań Windows i polecenia `plikret tasks run --due`. Kopia z PROD jest dozwolona, a zapis na PROD i usunięcia czekają na zgodę w `plikret consent`. Zgoda nie uruchamia planu: `plikret consent approve` podaje polecenie `plikret apply`, które go wykona.

`copies check` i `copies restore` kończą się kodem 6, gdy część plików jest uszkodzona albo pominięta.

## Ustawienia

`plikret config set` zmienia między innymi liczbę prób, czas czekania na sieć, limity prędkości, adres i porty aktywnego FTP oraz czas przechowywania kopii z wdrożeń:

```
plikret config set --limit-kib 2048 --hours 22:00-06:00 --hours-kib 0 --wait-minutes 30 --backup-days 90
```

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

Agent nie dostaje haseł ani terminala, a pliki, które mogą zawierać sekrety, są pomijane. Widzi jednak polecenia wdrożenia zapisane w planie, więc nie wpisuj w nich haseł. Plan zatwierdzasz w widoku **Zgody** albo poleceniem `plikret consent approve`.

Agent, który obsługuje interaktywny terminal na Twoim koncie Windows, mógłby wpisać tę zgodę sam. Nie zostawiaj go bez nadzoru.
