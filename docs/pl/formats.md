# Formaty danych

[README](../../README.md) · [Automatyzacja](automation.md) · [English](../en/formats.md)

| Dane | Gdzie | Wersja |
|:--|:--|:--|
| Baza: profile, projekty, historia, zadania | `data/plikret.db` | 1 |
| Sejf haseł | `data/vault.json` | 1 |
| Plan | plik z `plikret plan --out` | 1 |
| Kopia i synchronizacja menedżera serwerów | wskazany plik lub folder | 1 |
| Zaszyfrowana kopia strony | wskazany katalog | 1 |
| Eksport profili i opis projektu | JSON | 1 |

## Zasady zmian

1. Nowsza wersja programu czyta dane każdej wcześniejszej, od 0.1. Pilnuje tego test na danych utworzonych przez wersję 0.1.
2. Nowe pole ma wartość domyślną i nie zmienia numeru wersji.
3. Numer rośnie, gdy starszy program źle zrozumiałby dane. Starszy program odmawia wtedy ich otwarcia i niczego nie zmienia.
4. Zmianę numeru opisują notatki wydania.

Przed powrotem do starszej wersji programu zrób kopię katalogu `data`. Starszy program może pominąć pola, których nie zna, i zgubić je przy zapisie.

## Wynik `--json`

- Istniejące pola nie znikają i nie zmieniają znaczenia ani typu w ramach tej samej głównej wersji programu. Do 1.0 taka zmiana jest możliwa, ale opiszą ją notatki wydania.
- Nowe pola i nowe wartości mogą się pojawić. Skrypt powinien pomijać te, których nie zna.
- Kody wyjścia są stałe. Teksty komunikatów mogą się zmieniać, więc skrypt nie powinien na nich polegać.
