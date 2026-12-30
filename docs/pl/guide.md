# Przewodnik

[README](../../README.md) · [Automatyzacja](automation.md) · [English](../en/guide.md)

- [Instalacja bez pytań](#instalacja-bez-pytań)
- [Połączenia](#połączenia)
- [Kopiowanie plików](#kopiowanie-plików)
- [Synchronizacja i projekty](#synchronizacja-i-projekty)
- [Praca na plikach serwera](#praca-na-plikach-serwera)
- [Edycja plików](#edycja-plików)
- [Terminal SSH](#terminal-ssh)
- [Te same serwery na drugim komputerze](#te-same-serwery-na-drugim-komputerze)
- [Kopie stron i zadania](#kopie-stron-i-zadania)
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

W trybie pasywnym łączy się Plikret i działa to za routerem. W trybie aktywnym serwer łączy się z Twoim komputerem, więc zapora musi na to pozwalać. Tryb ustawisz globalnie lub dla profilu. Przez proxy tryb jest zawsze pasywny.

Dla trybu aktywnego podasz w Ustawieniach zewnętrzny adres IP i zakres portów, które przepuszcza router i zapora.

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

### Przerwane połączenie i kolejka

Gdy sieć zniknie, transfer czeka na jej powrót i zaczyna od miejsca przerwania. Liczbę prób, przerwę i czas czekania ustawisz w Ustawieniach. W S3 duży plik wraca do ostatniej potwierdzonej części.

Łączny limit prędkości może być inny w wybranych godzinach. Kolejność czekających transferów zmienisz przeciąganiem. Po zakończeniu kolejki Plikret może pokazać powiadomienie, uśpić albo wyłączyć komputer, z minutą na anulowanie.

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
| Symfony | `config/secrets/prod/prod.decrypt.private.php`, `public/uploads`, `var/log` |
| Next.js | `public/uploads` |
| Strona statyczna | `.well-known` |

Każde wdrożenie znajdziesz w **Historii**. Przycisk **Cofnij** przywraca pliki sprzed wdrożenia.

### Polecenia, wydania i sprawdzenie strony

Te ustawienia znajdziesz przy każdym celu projektu. Polecenia i wydania działają na serwerach SSH, a sprawdzenie strony z każdym protokołem.

- **Polecenia** przed wysłaniem plików i po nim, na przykład `php artisan migrate --force`. Widzisz je w planie i zatwierdzasz razem z nim. Historia je zapisuje, więc nie wpisuj w nich haseł.
- **Wydania**: każde wdrożenie trafia do nowego katalogu w `releases`, a dowiązanie `current` przełącza się dopiero po wysłaniu wszystkich plików. Serwer WWW musi wskazywać na `current`. Przycisk **Poprzednie wydanie** przełącza je z powrotem. Wydania przerwanego w trakcie wysyłania nie da się wybrać, a następne udane wdrożenie je usuwa.
- **Sprawdzenie strony**: adres, kod odpowiedzi i tekst. Gdy strona nie odpowiada poprawnie, Plikret zgłasza błąd i proponuje cofnięcie.

Plan może obejmować tylko pliki zmienione między dwoma commitami Gita. Ikona pliku w oknie planu pokazuje różnice w treści.

**Cofnięcie przywraca pliki. Nie cofa zmian w bazie danych ani skutków poleceń.**

**Zapisz opis do pliku** tworzy `plikret.json` w katalogu projektu: cele i reguły bez haseł. Możesz go trzymać w repozytorium, a inna osoba wczyta z niego projekt.

## Praca na plikach serwera

Te funkcje są w menu **Narzędzia** i w menu pod prawym przyciskiem myszy.

| Funkcja | Gdzie działa |
|:--|:--|
| Szukanie po nazwie, rozmiarze i dacie | wszędzie |
| Szukanie tekstu w plikach | SSH i ten komputer |
| Uprawnienia całego drzewa, osobno dla plików i katalogów | SFTP oraz FTP, jeśli serwer na to pozwala |
| Pakowanie i rozpakowywanie na serwerze | SSH |
| Rozmiar katalogów | wszędzie; wolne miejsce tylko, gdy serwer je podaje |
| Podgląd obrazów i tekstu | wszędzie |
| Zmiana wielu nazw z podglądem wyniku | wszędzie, z ograniczeniami S3 |
| Tymczasowe łącze do pliku | S3, najwyżej 7 dni |
| Tunel, na przykład do bazy danych | SSH |

Archiwum rozpakowuje się zawsze do nowego katalogu, więc niczego nie zastąpi. Tunel jest dostępny tylko dla programów na tym komputerze.

## Edycja plików

`F4` pobiera plik i otwiera go w wybranym edytorze. Po zapisaniu Plikret pokazuje plan odesłania albo, jeśli tak ustawisz, odsyła plik sam. Na serwerach PROD i przy konflikcie zawsze pyta.

## Terminal SSH

``Ctrl+` `` otwiera powłokę w katalogu z panelu, a w terminalu wraca do plików. Działa dla profili SFTP. `Ctrl+Shift+C` kopiuje zaznaczony tekst.

Polecenia z terminala wykonują się na serwerze od razu, bez planu i kopii.

Często używane polecenia zapiszesz w **Zapisane polecenia**. Wybrane trafia do terminala, ale uruchamia je dopiero Enter.

## Te same serwery na drugim komputerze

Kopia menedżera serwerów to jeden zaszyfrowany plik: profile z folderami, hasła, projekty, ulubione i zaufane klucze serwerów. Pliki kluczy SSH i ustawienia programu dołączysz na życzenie.

1. Na pierwszym komputerze otwórz **Ustawienia → Kopia i synchronizacja serwerów**, wskaż folder Dysku Google, OneDrive, Dropbox, Syncthing albo dysk sieciowy i ustaw hasło kopii.
2. Na drugim komputerze poczekaj, aż program chmury pobierze plik, wskaż ten sam folder i podaj to samo hasło.
3. Sprawdź listę zmian i zatwierdź ją.

Potem zmiany wymieniają się same. Gdy ten sam serwer zmieniono na dwóch komputerach, wybierasz wersję. Katalogi lokalne i ścieżki kluczy ustawiasz na każdym komputerze osobno.

Gdy wybierzesz tylko niektóre foldery, pozostałe serwery nie opuszczają komputera. Ich zmiany i usunięcie też zostają tylko na nim.

Plikret nie loguje się do chmury. Bez synchronizacji zapiszesz kopię do pliku i wczytasz ją gdzie indziej. Przed każdym wczytaniem obecny stan trafia do kopii lokalnej, z której możesz go przywrócić.

**Hasła kopii nie da się odzyskać.** Zapisz je poza tym komputerem.

## Kopie stron i zadania

Zadanie w widoku **Zadania** działa o wybranej godzinie w wybrane dni:

| Rodzaj | Co robi |
|:--|:--|
| Zaszyfrowane kopie z wersjami | kopiuje katalog z serwera i bazy danych na ten komputer; czyta tylko pliki zmienione od poprzedniej kopii |
| Zwykłe kopiowanie | kopiuje pliki na ten komputer albo na inny serwer |

Zrzut bazy MySQL lub PostgreSQL wymaga SSH oraz programu `mysqldump` lub `pg_dump` na serwerze. Plikret musi wtedy działać, także w tle, a sejf musi być otwarty. Zadanie, którego pora minęła, ruszy po uruchomieniu programu.

Zadanie niczego nie usuwa i nie zmienia serwera PROD bez człowieka. Taki plan czeka do 7 dni w widoku **Zgody**. Następne uruchomienie albo zmiana zadania wycofuje go. Plik, który wrócił do źródła, nie zostanie usunięty na podstawie starego planu.

Liczba zachowanych wersji dotyczy jednego zadania i jednego katalogu źródłowego. Po zmianie nazwy lub źródła zadania wcześniejsze wersje pozostają, dopóki ich nie usuniesz.

### Odtworzenie strony

1. W zadaniu wybierz **Kopie**. **Sprawdź** czyta całą kopię bez zapisywania plików i wymienia uszkodzone. Następne uruchomienie zadania zapisze je od nowa, jeśli nadal są na serwerze.
2. Odtwórz wersję w nowym katalogu. Pliki są w `files`, a bazy w `databases`. Uszkodzone pliki program pomija i wymienia, a resztę odtwarza.
3. Wyślij zawartość `files` na serwer.
4. Wyślij plik `.sql` poza katalog strony i wczytaj go w terminalu: `mysql -u UŻYTKOWNIK -p BAZA < plik.sql` albo `psql -U UŻYTKOWNIK BAZA < plik.sql`. Potem usuń go z serwera.

Bez hasła kopii nikt jej nie odczyta, także Ty.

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
