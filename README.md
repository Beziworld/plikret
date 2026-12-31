<div align="center">

<img src="crates/app/assets/logo.png" width="96" alt="">

# Plikret

**Klient SFTP, FTP, WebDAV i S3 dla Windows, który pokazuje plan, zanim zastąpi lub usunie pliki na serwerze.**

[![Checks](https://github.com/Beziworld/plikret/actions/workflows/checks.yml/badge.svg)](https://github.com/Beziworld/plikret/actions/workflows/checks.yml)
[![Licencja MIT](https://img.shields.io/badge/licencja-MIT-0e8a6d)](LICENSE)
![Windows 10 i 11](https://img.shields.io/badge/Windows-10%20i%2011-3b6ea8)

[Pobierz](https://github.com/Beziworld/plikret/releases/latest) &nbsp;·&nbsp; [Przewodnik](docs/pl/guide.md) &nbsp;·&nbsp; [Automatyzacja](docs/pl/automation.md) &nbsp;·&nbsp; [English](README.en.md)

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/images/window-light.pl.png">
  <img src="docs/images/window-dark.pl.png" alt="Okno Plikreta po porównaniu katalogu lokalnego z serwerem testowym. Pod panelami lista pięciu wysłanych plików.">
</picture>

</div>

Plikret służy do pracy z plikami na serwerach: przesyłania, porównywania, edycji i wdrożeń. Jest darmowy i otwarty, ma jedną wersję ze wszystkimi funkcjami. Nie wymaga konta i nie wysyła telemetrii, a profile i hasła trzyma we własnym katalogu.

## Plan, zgoda, kopia

<img src="docs/images/plan.pl.png" alt="Plan wysłania pięciu plików na serwer TEST: trzy nowe i dwa zastępowane, z wyborem działania przy każdym zastępowanym pliku.">

Przed wysłaniem, wdrożeniem lub usunięciem Plikret porównuje obie strony. Gdy coś ma zostać zastąpione lub usunięte, pokazuje pełną listę zmian i czeka na zgodę. Same nowe pliki wysyła od razu, chyba że serwer jest oznaczony jako PROD.

- Tuż przed zapisem sprawdza, czy ktoś w międzyczasie nie zmienił pliku na serwerze. Jeśli tak, zatrzymuje się i zgłasza konflikt.
- Zastępowane i usuwane pliki zachowuje w kopii, z której przywrócisz je w historii.
- Na serwerze oznaczonym jako PROD prosi o przepisanie nazwy profilu.

## Funkcje

| Obszar | Możliwości |
|:--|:--|
| **Protokoły** | SFTP, FTPS jawny i niejawny, FTP, WebDAV, S3 i zgodne magazyny |
| **Logowanie** | hasło, klucz SSH, agent SSH, kod jednorazowy, przejście przez serwer pośredniczący |
| **Praca z wieloma serwerami** | karta dla każdego połączenia, kopiowanie między serwerami bez zapisu na dysku |
| **Transfery** | kilka plików naraz, czekanie na sieć, wznawianie, limit prędkości, kontrola rozmiaru lub sumy SHA-256 |
| **Synchronizacja** | porównanie paneli, aktualizacja, lustro, tryb dwustronny z wykrywaniem konfliktów |
| **Projekty** | cele TEST i PROD z regułami ochrony, polecenia SSH, wydania, szablony dla Laravela, Symfony, Next.js, WordPressa i PrestaShop |
| **Pliki serwera** | szukanie, uprawnienia całego drzewa, archiwa, podgląd, zmiana wielu nazw, tunele SSH |
| **Drugi komputer** | zaszyfrowana kopia i synchronizacja menedżera serwerów przez folder Dysku Google, OneDrive lub Dropbox |
| **Kopie stron** | zadania o ustalonej porze, zaszyfrowane wersje, zrzut bazy MySQL i PostgreSQL |
| **Edycja** | plik z serwera otwarty w Twoim edytorze, zmiany odsyłane po zapisaniu |
| **Sieć** | proxy HTTP, SOCKS 4, SOCKS 5 i FTP, tryb aktywny i pasywny, transfer ASCII i binarny |
| **Przenoszenie profili** | import i eksport: FileZilla, WinSCP, OpenSSH, Cyberduck |
| **Automatyzacja** | polecenie `plikret` z wynikiem JSON, serwer MCP dla Claude Code i innych agentów |

### Terminal SSH obok plików

``Ctrl+` `` otwiera powłokę w katalogu, który masz w panelu. Korzysta z nawiązanego już połączenia SFTP, więc nie logujesz się drugi raz.

<img src="docs/images/terminal.pl.png" alt="Terminal SSH pod panelami plików, z listą plików w katalogu /srv/www/acme/shop.">

## Instalacja

Pobierz z [wydań](https://github.com/Beziworld/plikret/releases/latest) jeden z plików:

| Plik | Dla kogo |
|:--|:--|
| `Plikret-x.y.z-setup.exe` | Instalator z wyborem katalogów, pracy w tle i aktualizacji |
| `Plikret-x.y.z-windows-x86_64.zip` | Wersja przenośna, do rozpakowania w dowolnym katalogu z prawem zapisu |

Potrzebujesz 64-bitowego Windows 10 lub 11. Pliki nie mają jeszcze certyfikatu Authenticode, więc SmartScreen może wyświetlić ostrzeżenie. Instalację bez pytań opisuje [przewodnik](docs/pl/guide.md#instalacja-bez-pytań).

## Pierwsze połączenie

1. Kliknij **Nowe połączenie** albo zaimportuj profile z FileZilli.
2. Porównaj odcisk klucza z danymi od administratora serwera i zaakceptuj go.
3. Przeciągnij pliki między panelami i zatwierdź plan.

Skróty klawiszowe, synchronizację i ustawienia sieci znajdziesz w [przewodniku](docs/pl/guide.md).

## Bezpieczeństwo

| Obszar | Rozwiązanie |
|:--|:--|
| Hasła | sejf XChaCha20-Poly1305, otwierany kontem Windows (DPAPI), hasłem głównym (Argon2id) lub oboma |
| Serwery | nieznany klucz SSH lub certyfikat wymaga Twojej decyzji, zmieniony klucz blokuje połączenie |
| Produkcja | FTP bez szyfrowania jest dla profili PROD zablokowany |
| Aktualizacje | podpis Ed25519 i suma SHA-256, powrót do poprzedniej wersji, gdy nowa się nie uruchomi |
| Agenci | dostęp tylko do wskazanych profili, bez haseł i terminala, zapis po zgodzie człowieka |

Profile, sejf, dziennik i kopie leżą domyślnie w katalogu `data` obok programu. Plikret nie zapisuje niczego w AppData. Szczegóły i sposób zgłaszania luk: [SECURITY.md](SECURITY.md).

## Zużycie pamięci

Plikret rysuje okno bez silnika przeglądarki i bez OpenGL.

| Puste okno, bez połączeń | Pamięć prywatna w RAM | Pamięć zarezerwowana | Zestaw roboczy |
|:--|--:|--:|--:|
| Plikret 0.1.0 | 6,7 MB | 8,4 MB | 26,4 MB |
| FileZilla 3.72.1 | 11,6 MB | 16,9 MB | 50,7 MB |

Pomiar z jednego komputera z Windows 11. Z otwartymi połączeniami i dużymi katalogami oba programy zużywają więcej, a tych stanów jeszcze nie porównaliśmy.

Wersja 0.2.0 z otwartym połączeniem, po przejściu przez wszystkie widoki, zajęła najwyżej 75 MiB zestawu roboczego. Na lokalny serwer SFTP wysyłała 64 MiB/s i pobierała 40 MiB/s, a 1000 małych plików wysłała w 6 sekund. To pojedyncze pomiary z tego samego komputera, bez wpływu prawdziwej sieci.

## Stan projektu

Wersja 0.2. Testy automatyczne działają na lokalnych serwerach SFTP, FTP, FTPS, WebDAV i S3. Na żywych kontach nie sprawdziliśmy jeszcze żadnego [hostingu](docs/pl/hosting.md). Jeśli coś nie działa z Twoim serwerem, [zgłoś to](https://github.com/Beziworld/plikret/issues), podając protokół i nazwę programu serwera, bez adresów i haseł.

Chcesz zbudować program albo coś w nim zmienić? Zacznij od [CONTRIBUTING.md](CONTRIBUTING.md).

## Autor

Plikret tworzy **Kamil Ćwiertnia**, Beziworld. Rozwój możesz wesprzeć [darowizną](https://suppi.pl/kamilcwiertnia).

Kod jest dostępny na licencji [MIT](LICENSE). Licencje bibliotek zawiera plik `THIRD-PARTY.txt` dołączony do wydań.
