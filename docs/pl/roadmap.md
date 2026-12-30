# Plan rozwoju

[README](../../README.md) · [Przewodnik](guide.md) · [Automatyzacja](automation.md)

Cały ten zakres należy do wersji 0.2. Zaznaczone pozycje są w kodzie, a cztery niezaznaczone wymagają czegoś poza kodem: certyfikatu, żywych kont, niezależnej osoby i publicznego wydania.

| Temat | Co zyskujesz |
|:--|:--|
| [Kopia i synchronizacja menedżera serwerów](#te-same-serwery-na-każdym-komputerze) | te same serwery i hasła na każdym komputerze |
| [Transfery](#pewniejsze-transfery) | mniej ręcznego pilnowania kolejki |
| [Wdrożenia](#wdrożenia-bez-ręcznych-kroków) | wydanie strony bez ręcznych poleceń na serwerze |
| [Pliki i SSH](#praca-na-plikach-serwera) | mniej przełączania się do innych narzędzi |
| [Kopie stron i harmonogram](#kopie-stron-i-harmonogram) | regularne kopie serwerów bez pamiętania o nich |
| [Stabilność](#stabilność) | sprawdzona zgodność i podpisany instalator |

## Te same serwery na każdym komputerze

**Kopia**
- [x] Jeden zaszyfrowany plik: profile z folderami, hasła, projekty z regułami, ulubione i zaufane klucze serwerów.
- [x] Osobne hasło kopii, niezależne od konta Windows i hasła głównego.
- [x] Pliki kluczy SSH dołączane tylko na życzenie.
- [x] Automatyczna kopia lokalna po zmianach i wybór, ile ostatnich wersji zachować.
- [x] Ustawienia programu do wyboru: wygląd, transfery, sieć.

**Synchronizacja**
- [x] Wspólny folder: Dysk Google, OneDrive, Dropbox, Syncthing lub dysk sieciowy. Plikret nie loguje się do chmury.
- [x] Łączenie zmian z wielu komputerów, także usunięć.
- [x] Wybór wersji, gdy ten sam serwer zmieniono w dwóch miejscach.
- [x] Wykrywanie plików konfliktu, które tworzy program chmury, i plików pobranych tylko częściowo.
- [x] Wybór folderów profili, które mają być synchronizowane.
- [x] Osobne katalogi lokalne i ścieżki kluczy na każdym komputerze.
- [x] Stan synchronizacji w oknie: ostatnia wymiana, komputer, błąd.

**Przywracanie**
- [x] Kreator pierwszego uruchomienia: „Mam już kopię”.
- [x] Podgląd dodanych, zmienionych i usuniętych pozycji przed wczytaniem.
- [x] Powrót do stanu sprzed wczytania.
- [x] Polecenia `plikret backup` i `plikret sync` z wynikiem JSON.

**Cel:** na drugim komputerze po wskazaniu folderu i podaniu hasła można połączyć się z serwerem bez wpisywania jego danych, a równoczesna edycja na obu komputerach nie gubi żadnej zmiany.

## Pewniejsze transfery

- [x] Czekanie na powrót sieci.
- [x] Własna liczba prób i przerwa między nimi.
- [x] Wznawianie dużych plików w S3 od ostatniej wysłanej części.
- [x] Limit prędkości zależny od godziny.
- [x] Zmiana kolejności transferów przeciąganiem.
- [x] Działanie po zakończeniu kolejki: powiadomienie, uśpienie lub wyłączenie komputera.
- [x] Zewnętrzny adres IP i zakres portów dla aktywnego trybu FTP.
- [x] Podsumowanie nieudanych plików z ponowieniem tylko tych pozycji.

**Cel:** duży transfer kończy się poprawnie mimo kilkukrotnego odłączenia sieci.

## Wdrożenia bez ręcznych kroków

- [x] Polecenia SSH przed wdrożeniem i po nim, na przykład `php artisan migrate`. Są częścią planu i wymagają zgody.
- [x] Wdrożenie tylko plików zmienionych między dwoma commitami Git.
- [x] Tryb wydań: nowy katalog i przełączenie dowiązania `current`, z szybkim powrotem do poprzedniego wydania.
- [x] Sprawdzenie adresu strony po wdrożeniu i propozycja cofnięcia, gdy nie odpowiada.
- [x] Porównanie treści pliku lokalnego i zdalnego w oknie planu.
- [x] Szablony dla Symfony, Next.js i strony statycznej.
- [x] Plik projektu do repozytorium, bez haseł, wspólny dla zespołu.

Cofnięcie wdrożenia przywraca pliki. Nie cofa zmian w bazie danych ani skutków poleceń SSH, i program musi to jasno pokazywać.

**Cel:** aplikację Laravel można wdrożyć i cofnąć jej pliki bez otwierania terminala.

## Praca na plikach serwera

- [x] Szukanie plików w podkatalogach po nazwie, rozmiarze i dacie, a przez SSH także po treści.
- [x] Uprawnienia dla całego drzewa, osobno dla plików i katalogów.
- [x] Pakowanie i rozpakowywanie archiwów na serwerze przez SSH.
- [x] Rozmiar katalogów i wolne miejsce na serwerze.
- [x] Podgląd obrazów i tekstu bez otwierania edytora.
- [x] Zmiana nazw wielu plików z podglądem wyniku.
- [x] Czasowe łącza do plików w S3.
- [x] Tunele SSH, na przykład do bazy danych na serwerze.
- [x] Zapisane polecenia w terminalu.

**Cel:** plik na dużym serwerze można znaleźć i zmienić bez znajomości jego ścieżki.

## Kopie stron i harmonogram

- [x] Zadania o ustalonej porze: pobranie katalogu lub kopia na inny serwer.
- [x] Kopie przyrostowe z liczbą zachowywanych wersji i limitem miejsca.
- [x] Zrzut bazy MySQL i PostgreSQL przez SSH jako część kopii.
- [x] Szyfrowanie kopii stron.
- [x] Próba odtworzenia, która sprawdza, czy kopię da się odczytać.
- [x] Powiadomienie o błędzie i o zadaniu, które się nie odbyło.
- [x] Porządkowanie starych kopii tworzonych przez wdrożenia.

Harmonogram działa, gdy użytkownik jest zalogowany, a sejf otwarty. Zadania usuwające dane na serwerze nadal wymagają zgody.

**Cel:** kopię strony z bazą można odtworzyć na pustym serwerze testowym.

## Stabilność

- [ ] Podpis Authenticode programu i instalatora. Budowanie podpisuje pliki, gdy ma certyfikat. Trzeba go kupić.
- [ ] [Lista hostingów](hosting.md) sprawdzonych na żywych kontach. Jest sposób sprawdzania, wyników jeszcze nie ma.
- [ ] Niezależny przegląd bezpieczeństwa sejfu, synchronizacji i aktualizacji. Potrzebna jest osoba spoza projektu.
- [x] Obsługa klawiaturą i nazwy kontrolek dla czytnika ekranu. Z prawdziwym czytnikiem jeszcze nie sprawdzono.
- [x] Pomiary pamięci i szybkości z otwartymi połączeniami i dużymi katalogami.
- [x] Stały format danych, kopii i wyniku JSON, z [opisaną zasadą zmian](formats.md).
- [ ] Pakiet w `winget`. Manifest tworzy `packaging/winget.ps1`, a zgłosić go można po publicznym wydaniu.

## Pomysły na później

- Wersja dla Linuksa i macOS.
- Synchronizacja menedżera przez własny serwer SFTP, WebDAV lub S3, bez programu chmury.
- Klucze sprzętowe FIDO2 dla SSH.
- Współdzielenie wybranych profili w zespole.
- Kolejne języki.

## Czego nie planujemy

- Konta Plikret i własnej chmury.
- Telemetrii.
- Płatnej wersji z dodatkowymi funkcjami.
- Dostępu agentów do haseł.
