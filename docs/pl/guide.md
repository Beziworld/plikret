# Przewodnik

[README](../../README.md) · [Automatyzacja](automation.md) · [English](../en/guide.md)

- [Instalacja bez pytań](#instalacja-bez-pytań)
- [Połączenia](#połączenia)
- [Kopiowanie plików](#kopiowanie-plików)
- [Synchronizacja i projekty](#synchronizacja-i-projekty)
- [Edycja plików](#edycja-plików)
- [Terminal SSH](#terminal-ssh)
- [Skróty klawiszowe](#skróty-klawiszowe)
- [Dane programu](#dane-programu)
- [Praca w tle i aktualizacje](#praca-w-tle-i-aktualizacje)

## Instalacja bez pytań

```
Plikret-x.y.z-setup.exe /VERYSILENT /DATADIR="D:\Dane" /MODE=background /UPDATES=auto
```

| Parametr | Wartości | Domyślnie |
|:--|:--|:--|
| `/DIR` | katalog programu | `Program Files\Plikret` na pierwszym dysku innym niż systemowy |
| `/DATADIR` | katalog danych | `data` w katalogu programu |
| `/MODE` | `window`: działa przy otwartym oknie<br>`background`: działa dalej po zamknięciu okna<br>`autostart`: działa od zalogowania | `window` |
| `/UPDATES` | `auto`, `notify`, `off` | `auto` |

Windows prosi o zgodę administratora tylko wtedy, gdy katalog jest chroniony i jeszcze nie istnieje. Ponowna instalacja zachowuje ustawienia i dane. Odinstalowanie bez pytań zostawia dane.

## Połączenia

Nowy profil dodasz przyciskiem **Nowe połączenie** lub `Ctrl+N`. Profile z FileZilli, WinSCP, OpenSSH i Cyberducka zaimportujesz w widoku połączeń. Hasła przechodzą tylko wtedy, gdy je zaznaczysz.

Oznacz profil jako DEV, TEST lub PROD. Dla PROD program żąda przepisania nazwy przed zapisem i nie pozwala na FTP bez szyfrowania. Profil **tylko do odczytu** odrzuca zapisy i nie otwiera terminala.

### Tryb FTP

W trybie pasywnym łączy się Plikret i działa to za routerem. W trybie aktywnym serwer łączy się z Twoim komputerem, więc zapora musi na to pozwalać. Tryb ustawisz globalnie lub dla profilu. Przez proxy tryb jest zawsze pasywny. Zewnętrznego adresu IP i zakresu portów dla trybu aktywnego nie można ustawić.

### Proxy

![Ustawienia kopiowania plików i proxy](../images/network.pl.png)

| Rodzaj | Uwagi |
|:--|:--|
| HTTP, SOCKS 5 | dla każdego protokołu |
| SOCKS 4 | dla każdego protokołu; WebDAV, S3 i aktualizacje bez nazwy użytkownika |
| Proxy FTP | tylko FTP bez szyfrowania; do FTPS użyj HTTP lub SOCKS |

Profil może pomijać proxy. Zmiana ustawień proxy zamyka otwarte połączenia.

## Kopiowanie plików

Przeciągnij pliki między panelami albo użyj `Ctrl+→` i `Ctrl+←`. Oba panele mogą pokazywać serwery: Plikret przesyła wtedy dane przez Twój komputer, bez zapisywania ich na dysku.

### Istniejące pliki

Regułę wybierzesz w Ustawieniach, osobno dla wysyłania i pobierania. W oknie planu zmienisz ją dla wszystkich plików lub dla jednego.

| Reguła | Działanie |
|:--|:--|
| Pytaj | pokazuje plan i czeka na decyzję |
| Zastąp | zastępuje i zachowuje kopię |
| Nowszy, inny rozmiar | zastępuje tylko pliki spełniające warunek |
| Dokończ | dopisuje brakujący koniec, jeśli ostatni 1 MiB istniejącej części jest zgodny |
| Nowa nazwa | zapisuje obok, np. `raport (1).csv` |
| Pomiń | zostawia istniejący plik |

Reguła inna niż „Pytaj” działa bez dalszych pytań. Serwery PROD zawsze wymagają potwierdzenia. Dokończenie nie tworzy kopii, bo niczego nie nadpisuje. Nie działa dla WebDAV i S3.

### Typ transferu FTP

Domyślny jest tryb **binarny**, w którym pliki docierają bez zmian. W trybie **ASCII** końce wierszy mogą się zmienić, więc sumy kontrolnej nie da się sprawdzić. Tryb **automatyczny** wybiera według rozszerzenia. Wdrożenia i edytowane pliki są zawsze binarne.

## Synchronizacja i projekty

`F9` porównuje otwarte katalogi, a `F8` synchronizuje je razem z podkatalogami.

| Tryb | Działanie |
|:--|:--|
| Aktualizacja | dodaje i zastępuje, niczego nie usuwa |
| Lustro | dodatkowo usuwa pliki, których nie ma w źródle |
| Dwustronny | przenosi zmiany w obie strony i wskazuje konflikty |

**Projekt** łączy katalog lokalny z celami, na przykład `test` i `live`, i pamięta reguły. Pliki chronione i wykluczone nie trafiają do planu. Szablony mają gotowe reguły:

| Szablon | Przykłady chronionych ścieżek |
|:--|:--|
| Laravel | `storage`, `public/storage`, `auth.json` |
| WordPress | `wp-config.php`, `wp-content/uploads` |
| PrestaShop | `app/config/parameters.php`, `img`, `upload`, `download` |

Każde wdrożenie znajdziesz w **Historii**. Przycisk **Cofnij** przywraca pliki sprzed wdrożenia.

## Edycja plików

`F4` pobiera plik i otwiera go w wybranym edytorze. Po zapisaniu Plikret pokazuje plan odesłania albo, jeśli tak ustawisz, odsyła plik sam. Na serwerach PROD i przy konflikcie zawsze pyta.

## Terminal SSH

``Ctrl+` `` otwiera powłokę w katalogu z panelu, a w terminalu wraca do plików. Działa dla profili SFTP. `Ctrl+Shift+C` kopiuje zaznaczony tekst.

Polecenia z terminala wykonują się na serwerze od razu, bez planu i kopii.

## Skróty klawiszowe

| Klawisz | Działanie | Klawisz | Działanie |
|:--|:--|:--|:--|
| `Ctrl+P` | szukaj połączeń i poleceń | `Ctrl+N` | nowe połączenie |
| `Ctrl+→` | kopiuj do prawego panelu | `Ctrl+←` | kopiuj do lewego panelu |
| `F2` | zmień nazwę | `F4` | edytuj |
| `F5` | odśwież | `F7` | nowy katalog |
| `F8` | synchronizuj | `F9` | porównaj |
| `Delete` | usuń | `Backspace` | katalog wyżej |
| `Ctrl+F` | filtruj pliki | `Ctrl+L` | wpisz ścieżkę |
| `Ctrl+D` | dodaj do ulubionych | `Ctrl+U` | zamień panele |
| `Ctrl+Tab` | następna karta | `Ctrl+W` | zamknij kartę |
| `Ctrl+B` | pasek boczny | `Ctrl+J` | panel transferów |

## Dane programu

Profile, sejf, dziennik i kopie zapasowe leżą w jednym katalogu, domyślnie `data` obok programu. Przeniesiesz go w Ustawieniach albo poleceniem `plikret config data`. W rejestrze jest tylko wpis instalatora oraz, na Twoje życzenie, uruchamianie z Windows i zmienna PATH.

Sejf otwierany kontem Windows nie otworzy się na innym komputerze. Przed przeniesieniem ustaw hasło główne.

## Praca w tle i aktualizacje

Po zamknięciu okna Plikret może działać dalej z ikoną przy zegarze. Nie instaluje usługi Windows, bo ta działa na innym koncie i mogłaby otworzyć sejf tylko po osłabieniu jego ochrony.

W trybie `auto` nowa wersja instaluje się, gdy okno jest zamknięte, nic nie jest przesyłane i nie ma otwartego terminala.

```
plikret config set --background true --autostart true --updates auto
plikret update --install
```
