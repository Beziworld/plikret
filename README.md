# Plikret

Klient SFTP, FTPS, FTP, WebDAV i S3 dla Windows. Działa lokalnie, bez konta i telemetrii. Interfejs po polsku i angielsku.

*A local SFTP, FTPS, FTP, WebDAV and S3 client for Windows, in Polish and English. MIT licence.*

## Instalacja

Pobierz z [wydań](https://github.com/Beziworld/plikret/releases/latest):

- `Plikret-x.y.z-setup.exe`: instalator, bez uprawnień administratora. Pyta o katalog programu i danych, pracę w tle i aktualizacje.
- `Plikret-x.y.z-windows-x86_64.zip`: wersja przenośna. Rozpakuj w dowolnym katalogu, w którym możesz zapisywać.

Pliki nie mają certyfikatu Authenticode, więc Windows SmartScreen może pokazać ostrzeżenie przy pierwszym uruchomieniu.

Instalacja bez pytań:

```
Plikret-x.y.z-setup.exe /VERYSILENT /DIR="D:\Plikret" /DATADIR="D:\Dane" /MODE=background /UPDATES=auto
```

| Parametr | Wartości | Domyślnie |
|---|---|---|
| `/DATADIR` | katalog danych | `data` w katalogu programu |
| `/MODE` | `window` (działa tylko przy otwartym oknie), `background` (działa dalej po zamknięciu okna), `autostart` (działa od zalogowania) | `window` |
| `/UPDATES` | `auto`, `notify`, `off` | `auto` |

Ponowna instalacja nie zmienia ustawień ani danych. Odinstalowanie pyta, czy usunąć dane; bez pytań zawsze je zostawia.

## Dane

Profile, sejf z hasłami, dziennik i kopie zapasowe leżą w jednym katalogu, domyślnie `data` obok programu. Program nie zapisuje niczego w AppData. W rejestrze powstaje tylko wpis instalatora oraz, na życzenie, wpis uruchamiania z Windows i zmienna PATH.

Sejf jest związany z kontem Windows. Aby otworzyć go na innym komputerze, ustaw wcześniej hasło główne.

## Praca w tle

Plikret nie instaluje usługi Windows. Usługa działa na innym koncie i mogłaby otworzyć sejf tylko po osłabieniu jego ochrony. Zamiast niej program może działać dalej na Twoim koncie, z ikoną przy zegarze. Restart jest w menu, przy ikonie i w ustawieniach.

```
plikret config set --background true --autostart true --updates auto
```

## Aktualizacje

Program pobiera nowe wersje z wydań tego repozytorium i sprawdza podpis Ed25519 oraz sumę SHA-256. W trybie `auto` instaluje je, gdy okno jest zamknięte i nic nie jest przesyłane. Jeśli nowa wersja się nie uruchamia, wraca poprzednia.

Z terminala: `plikret update` sprawdza, `plikret update --install` instaluje.

## Claude Code i inne agenty

```
claude mcp add plikret -- "D:\Plikret\plikret.exe" mcp
```

Agent widzi tylko profile, którym nadasz dostęp. Zmiany plików przygotowuje jako plan, a zatwierdza je człowiek w oknie programu albo poleceniem `plikret consent`. Agent z dostępem do interaktywnego terminala mógłby wpisać tę zgodę sam, dlatego nie dawaj mu go bez nadzoru.

## Budowanie

Wymagane: Rust i [Inno Setup 6](https://jrsoftware.org/isdl.php).

```
cargo test --workspace
pwsh packaging/build.ps1
```

Wynik trafia do `dist`.

### Wydanie

1. Zmień `version` w `Cargo.toml` i dodaj `packaging/notes/<wersja>.pl.txt` oraz `.en.txt`.
2. Wypchnij tag `v<wersja>`. Workflow `Release` buduje, podpisuje i publikuje pliki.

Klucz podpisu to sekret `PLIKRET_SIGNING_KEY` w środowisku `release`. Klucz publiczny jest w `crates/net/update-keys.txt`. Bez klucza prywatnego nie da się wydać aktualizacji dla zainstalowanych kopii, więc trzymaj jego kopię poza komputerem.

## Licencja

MIT. Licencje użytych bibliotek są w pliku `THIRD-PARTY.txt` w każdym wydaniu.
