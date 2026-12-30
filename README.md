<div align="center">

<img src="crates/app/assets/logo.png" width="112" alt="">

# Plikret

**Klient SFTP, FTPS, FTP, WebDAV i S3 dla Windows**

Pokazuje plan, zanim zmieni pliki na serwerze, i robi kopię tego, co zastępuje.<br>
Działa lokalnie, bez konta, telemetrii i płatnej wersji.

[![Checks](https://github.com/Beziworld/plikret/actions/workflows/checks.yml/badge.svg)](https://github.com/Beziworld/plikret/actions/workflows/checks.yml)
[![Licencja MIT](https://img.shields.io/badge/licencja-MIT-0e8a6d)](LICENSE)

[Pobierz](https://github.com/Beziworld/plikret/releases/latest) · [Pierwsze kroki](#pierwsze-kroki) · [Bezpieczeństwo](#bezpieczeństwo) · [English](README.en.md)

</div>

![Dwa panele: katalog lokalny i serwer testowy po porównaniu, niżej lista zakończonych transferów](docs/window-dark.png)

## Co robi

| | |
|---|---|
| **Połączenia** | SFTP, FTPS (jawny i niejawny), FTP, WebDAV, S3 i zgodne magazyny. Logowanie hasłem, kluczem, agentem SSH albo kodem jednorazowym, także przez serwer pośredniczący SSH. |
| **Karty** | Każdy serwer ma własną kartę, a połączenie pozostaje otwarte przy przełączaniu. |
| **Transfery** | Kilka plików naraz, wznawianie, limit prędkości, kontrola rozmiaru albo sumy kontrolnej. |
| **Istniejące pliki** | Pytanie albo stała reguła: zastąp, zastąp starsze lub innej wielkości, dokończ, zapisz pod nową nazwą, pomiń. |
| **Sieć** | Proxy HTTP, SOCKS 4 i SOCKS 5, proxy FTP, tryb aktywny i pasywny, transfer automatyczny, ASCII i binarny. |
| **Między serwerami** | Kopiowanie z serwera na serwer prosto z panelu do panelu, bez zapisywania plików na dysku. |
| **Edycja** | `F4` otwiera plik w Twoim edytorze. Po zapisaniu Plikret odsyła zmiany i ostrzega, gdy ktoś w międzyczasie zmienił plik na serwerze. |
| **Terminal SSH** | ``Ctrl+` `` otwiera powłokę w bieżącym katalogu serwera SFTP, bez drugiego logowania. |
| **Porównanie i synchronizacja** | Aktualizacja, lustro albo kierunek dwustronny, z wykrywaniem konfliktów. |
| **Projekty** | Katalog lokalny z celami TEST i PROD oraz regułami, czego nie ruszać. Gotowe reguły dla Laravela, WordPressa i PrestaShop. |
| **Przenoszenie profili** | Import i eksport: FileZilla, WinSCP, OpenSSH, Cyberduck. |
| **Automatyzacja** | Polecenie `plikret` z wynikiem w JSON oraz serwer MCP dla Claude Code i podobnych narzędzi. |

<details>
<summary>Motyw jasny</summary>

![To samo okno w jasnym motywie](docs/window-light.png)

</details>

## Plan przed zmianą

Wysłanie, usunięcie, wdrożenie i odesłanie pliku z edytora przechodzą tę samą drogę:

1. Plikret porównuje obie strony i pokazuje, co powstanie, co zostanie zastąpione, a co usunięte.
2. Tuż przed zapisem sprawdza, czy plik na serwerze jest nadal taki jak w planie. Jeśli nie, zatrzymuje się na konflikcie.
3. Zachowuje kopię zastępowanych i usuwanych plików. Z historii można je przywrócić.

Na serwerze oznaczonym jako PROD trzeba dodatkowo przepisać nazwę profilu. Profil tylko do odczytu odrzuca każdy zapis i nie otwiera terminala.

## Instalacja

Wymagany jest Windows 10 lub 11 (64-bit). Pliki są na stronie [wydań](https://github.com/Beziworld/plikret/releases/latest):

- **`Plikret-x.y.z-setup.exe`**: instalator. Pyta o katalog programu i danych, pracę w tle i aktualizacje. Domyślnie wybiera `Program Files\Plikret` na pierwszym dysku innym niż systemowy.
- **`Plikret-x.y.z-windows-x86_64.zip`**: wersja przenośna. Rozpakuj w katalogu, w którym możesz zapisywać.

Pliki nie mają certyfikatu Authenticode, więc SmartScreen może pokazać ostrzeżenie przy pierwszym uruchomieniu.

<details>
<summary>Instalacja bez pytań</summary>

```
Plikret-x.y.z-setup.exe /VERYSILENT /DATADIR="D:\Dane" /MODE=background /UPDATES=auto
```

| Parametr | Wartości | Domyślnie |
|---|---|---|
| `/DIR` | katalog programu | `Program Files\Plikret` |
| `/DATADIR` | katalog danych | `data` w katalogu programu |
| `/MODE` | `window`: działa przy otwartym oknie<br>`background`: działa dalej po zamknięciu okna<br>`autostart`: działa od zalogowania | `window` |
| `/UPDATES` | `auto`, `notify`, `off` | `auto` |

Windows prosi o zgodę administratora tylko wtedy, gdy katalog jest chroniony i jeszcze nie istnieje. Ponowna instalacja zachowuje ustawienia i dane. Odinstalowanie bez pytań zostawia dane.

</details>

## Pierwsze kroki

1. **Dodaj serwer** przyciskiem „Nowe połączenie” albo użyj „Importuj z FileZilli”.
2. **Sprawdź odcisk klucza** przy pierwszym połączeniu i zaakceptuj go. Program od razu pokaże pliki.
3. **Przeciągnij pliki** między panelami albo zaznacz je i naciśnij „Wyślij” lub „Pobierz”.

| Klawisz | Działanie |
|---|---|
| `Ctrl+P` | szukanie połączeń i poleceń |
| `Ctrl+→`, `Ctrl+←` | kopiowanie zaznaczonych do prawego lub lewego panelu |
| `F4` | edycja pliku |
| `F8`, `F9` | synchronizacja, porównanie |
| ``Ctrl+` `` | terminal SSH, a w terminalu powrót do plików |
| `Ctrl+Tab`, `Ctrl+W` | następna karta, zamknięcie karty |

Pełną listę pokazuje menu Pomoc.

### Połączenia i kopiowanie

Zachowanie wobec istniejących plików, typ transferu FTP, tryb połączeń i proxy ustawisz w „Ustawieniach”. Tryb FTP i pominięcie proxy można też wybrać osobno dla profilu.

- Reguła inna niż „Pytaj” działa bez dodatkowego pytania. Serwery PROD zawsze wymagają potwierdzenia.
- Domyślny typ transferu to binarny, więc pliki docierają bez zmian. W trybie ASCII końce wierszy mogą się zmienić i sumy kontrolnej nie da się sprawdzić.
- Tryb aktywny wymaga, by serwer mógł połączyć się z Twoim komputerem. Przez proxy tryb jest zawsze pasywny.
- Proxy FTP działa tylko bez szyfrowania. Do FTPS użyj proxy HTTP lub SOCKS.
- WebDAV i S3 nie przekazują nazwy użytkownika do proxy SOCKS 4.

## Bezpieczeństwo

- **Hasła** leżą w sejfie szyfrowanym XChaCha20-Poly1305. Otwiera go konto Windows (DPAPI), hasło główne (Argon2id) albo oba. Hasła można też nie zapisywać i podawać przy każdym połączeniu.
- **Tożsamość serwera** jest sprawdzana zawsze. Nieznany klucz SSH i certyfikat, którego Windows nie uznaje, wymagają Twojej decyzji. Zmieniony klucz blokuje połączenie.
- **FTP bez szyfrowania** nie jest dozwolony dla serwerów PROD.
- **Eksport** pomija hasła, dopóki ich nie zaznaczysz.
- **Aktualizacje** mają podpis Ed25519 i sumę SHA-256. Jeśli nowa wersja się nie uruchamia, wraca poprzednia.

### Gdzie są dane

Profile, sejf, dziennik i kopie zapasowe leżą w jednym katalogu, domyślnie `data` obok programu. Można go przenieść w ustawieniach. Plikret nie zapisuje niczego w AppData. W rejestrze jest tylko wpis instalatora oraz, na życzenie, uruchamianie z Windows i zmienna PATH.

Sejf jest związany z kontem Windows. Zanim przeniesiesz go na inny komputer, ustaw hasło główne.

## Pamięć

Plikret rysuje okno sam, bez silnika przeglądarki i bez OpenGL. Pomiar na jednym komputerze z Windows 11, puste okno bez połączeń:

| | Pamięć prywatna w RAM | Pamięć zarezerwowana | Zestaw roboczy |
|---|---:|---:|---:|
| Plikret 0.1 | 6,7 MB | 8,4 MB | 26,4 MB |
| FileZilla 3.72.1 | 11,6 MB | 16,9 MB | 50,7 MB |

Zużycie rośnie z liczbą otwartych połączeń i wielkością katalogów. Tych stanów jeszcze nie porównano.

## Wiersz poleceń

```
plikret sites add sklep --protocol sftp --host example.com --user deploy --auth key --key C:\klucze\id_ed25519 --env test
plikret put dist\ sklep:/var/www/sklep --dry-run
plikret copy stary:/var/www/pliki nowy:/var/www/pliki --verify
plikret put raport.csv sklep:/var/www/dane --existing newer
plikret config proxy socks5 --host proxy.example.com --port 1080
plikret plan --project Sklep --target test --out plan.json
plikret apply --plan plan.json
```

`--json` zwraca wynik dla skryptów, a `--non-interactive` wyłącza pytania. Brak wymaganej zgody kończy wtedy pracę kodem 5, konflikt kodem 4. Każde polecenie ma `--help`.

## Claude Code i inne agenty

```
claude mcp add plikret -- "D:\Program Files\Plikret\plikret.exe" mcp
```

Agent widzi tylko profile, którym nadasz dostęp, i nie dostaje haseł ani terminala SSH. Zmiany plików przygotowuje jako plan. Zatwierdza je człowiek w oknie programu albo poleceniem `plikret consent`.

Agent z dostępem do interaktywnego terminala na Twoim komputerze mógłby wpisać tę zgodę sam, dlatego nie zostawiaj mu go bez nadzoru.

## Praca w tle i aktualizacje

Plikret może działać dalej po zamknięciu okna, z ikoną przy zegarze. Nie instaluje usługi Windows, bo ta działa na innym koncie i mogłaby otworzyć sejf tylko po osłabieniu jego ochrony.

W trybie `auto` nowa wersja instaluje się, gdy okno jest zamknięte, nic nie jest przesyłane i nie ma otwartej sesji terminala.

```
plikret config set --background true --autostart true --updates auto
plikret update --install
```

## Stan projektu

Wersja 0.1. Testy automatyczne działają na lokalnych serwerach SFTP, FTP, FTPS, WebDAV i S3. Zgodność z konkretnymi hostingami dopiero się potwierdza, więc zgłoszenia są bardzo pomocne.

Błąd lub pomysł zgłoś w [Issues](https://github.com/Beziworld/plikret/issues). Podaj protokół i program serwera, a usuń z opisu adresy, loginy i hasła. Budowanie ze źródeł i zasady zmian opisuje [CONTRIBUTING.md](CONTRIBUTING.md).

## Autor i wsparcie

Plikret tworzy **Kamil Ćwiertnia** w ramach Beziworld. Jeśli program oszczędza Ci czas, możesz [przekazać darowiznę](https://suppi.pl/kamilcwiertnia). Wpłata jest dobrowolna i nie odblokowuje żadnych funkcji, bo wszystkie są dostępne od razu.

## Licencja

[MIT](LICENSE). Licencje użytych bibliotek są w pliku `THIRD-PARTY.txt` w każdym wydaniu.
