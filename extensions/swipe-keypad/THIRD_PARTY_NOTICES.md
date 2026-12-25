# Swipe-KeyPad 0.3.1 — Third-party notices / Уведомления о сторонних компонентах

Дата: 2026-12-25. Продукт: **Just4Sense Mouse** (DualSense Mouse), расширение
**Swipe-KeyPad 0.3.1** (`extensions/swipe-keypad`).

Этот файл входит в пакет расширения вместе с `SOURCES.md` и распространяется
в `dist/extensions/swipe-keypad/` и в архиве `swipe-keypad-0.3.1.zip` (плоский
zip из `package` в `extension.json`: `swipe-keypad.exe`, `extension.json`,
`model.json`, `lexicon.bin`, `SOURCES.md`, `THIRD_PARTY_NOTICES.md`).
Исходные списки слов и биграмм в репозиторий не входят — только производные
данные `data/lexicon.bin`.

Краткая сводка:

| Компонент | Где используется | Лицензия | Автор / источник |
| --- | --- | --- | --- |
| FrequencyWords (`ru_full.txt`, `en_full.txt`, 2018) | `lexicon.bin`: 60 000 RU + 50 000 EN слов, частоты | MIT | Hermit Dave, <https://github.com/hermitdave/FrequencyWords> |
| `predictive-bigrams` (`ru_bigrams_50k.txt`, `en_bigrams_50k.txt`) / Leipzig Corpora Collection | `lexicon.bin`: словесные биграммы (18 645 RU + 19 029 EN) | CC BY 4.0 | synth-inc, <https://github.com/synth-inc/predictive-bigrams>; Leipzig Corpora Collection (D. Goldhahn, T. Eckart, U. Quasthoff), <https://corpora.uni-leipzig.de/> |
| FlorisBoard `StatisticalGlideTypingClassifier.kt` | только идея подхода; код и данные не копировались | Apache-2.0 | FlorisBoard, <https://github.com/FlorisBoard/FlorisBoard> |
| Rust-крейты (см. `Cargo.lock`) | статически слинкованы в `swipe-keypad.exe` | MIT / Apache-2.0 / Unlicense | см. раздел 4 |
| `dsm-reporter` | очередь отчётов об ошибках (крейт этого же проекта) | EULA проекта | `crates/dsm-reporter` |
| `data/model.json`, раскладки, параметры декодера, подсказки | `model.json` | оригинальные данные проекта (EULA) | этот репозиторий |

---

## 1. FrequencyWords — MIT License

**Attribution / Атрибуция:** частотные словари русского и английского языков
построены по спискам **FrequencyWords** (`hermitdave/FrequencyWords`),
<https://github.com/hermitdave/FrequencyWords>, файлы
`content/2018/ru/ru_full.txt` и `content/2018/en/en_full.txt`.

**Changes / Изменения:** списки приведены к нижнему регистру; отфильтрованы
слова не из алфавита раскладки и длиной вне 2–18 символов; дубликаты
объединены по максимуму частоты; отобраны топ-60 000 русских и топ-50 000
английских слов; частоты преобразованы в логарифмические веса (единицы
1/4096, `u16`); результат упакован в бинарный формат `lexicon.bin` v2
(`src/bin/gen_lexicon.rs`, `src/lexicon.rs`). Исходные файлы не
распространяются.

```text
MIT License

Copyright (c) 2016 Hermit Dave

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

---

## 2. Word bigrams — Leipzig Corpora Collection via synth-inc/predictive-bigrams — CC BY 4.0

**Attribution / Атрибуция:** словесные биграммы «предыдущее слово → следующее
слово» в `lexicon.bin` (до 8 следующих слов на контекст; 18 645 RU + 19 029 EN
пар) являются производными от таблиц
**`data/ru_bigrams_50k.txt`** и **`data/en_bigrams_50k.txt`** репозитория
**synth-inc/predictive-bigrams**, <https://github.com/synth-inc/predictive-bigrams>,
которые, в свою очередь, построены по **Leipzig Corpora Collection**
(Universität Leipzig; D. Goldhahn, T. Eckart, U. Quasthoff),
<https://corpora.uni-leipzig.de/> / <https://wortschatz.uni-leipzig.de/>.

**License / Лицензия:** Creative Commons Attribution 4.0 International
(CC BY 4.0), <https://creativecommons.org/licenses/by/4.0/> (юридический текст —
<https://creativecommons.org/licenses/by/4.0/legalcode>). Полный текст
лицензии приведён в приложении A ниже.

**Changes / Изменения:** исходные таблицы `prev<TAB>next<TAB>count`
отфильтрованы по словарю `lexicon.bin` (оставлены пары, где оба слова входят
в соответствующий язык), нижний регистр, исключены пары `prev == next` и
неизвестные слова; для каждого слова-контекста оставлено не более 8 следующих
слов; частоты нормированы в диапазон 0…10 и сохранены как веса `u16` в
единицах 1/4096; результат упакован в `lexicon.bin` v2. Предложения, тексты
корпусов и персональные данные не воспроизводятся.

Это произведение (производные данные в `lexicon.bin`) распространяется под
CC BY 4.0; указание авторства приведено здесь и в `SOURCES.md`. Упоминание
Leipzig Corpora Collection, Universität Leipzig и synth-inc не означает их
одобрения или поддержки данного проекта.

---

## 3. FlorisBoard — идея подхода (Apache-2.0), код не копировался

Свайп-декодер вдохновлён открытым классификатором FlorisBoard
`StatisticalGlideTypingClassifier.kt` (FlorisBoard,
<https://github.com/FlorisBoard/FlorisBoard>, лицензия Apache-2.0,
<https://www.apache.org/licenses/LICENSE-2.0>). Код, веса, тепловые карты и
какие-либо данные FlorisBoard в проект **не копировались и не включались**;
`src/decoder.rs` — самостоятельная реализация на Rust.

---

## 4. Rust-крейты, статически слинкованные в `swipe-keypad.exe`

Точные версии зафиксированы в `Cargo.lock` (корень `extensions/swipe-keypad`):

- `serde`, `serde_core`, `serde_derive` 1.0.230 — MIT OR Apache-2.0;
- `serde_json` 1.0.157 — MIT OR Apache-2.0;
- `itoa` 1.0.19 — MIT OR Apache-2.0;
- `memchr` 2.8.4 — Unlicense OR MIT;
- `zmij` 1.0.23 — MIT;
- `proc-macro2` 1.0.107, `quote` 1.0.47, `syn` 3.0.10 — MIT OR Apache-2.0 (proc-macro/build-time);
- `unicode-ident` 1.0.27 — (MIT OR Apache-2.0) AND Unicode-3.0 (proc-macro/build-time);
- `windows-link` 0.101.0, `windows-sys` 0.101.0 — MIT OR Apache-2.0.

Тексты лицензий этих крейтов доступны на crates.io для указанных версий и в
их исходных репозиториях; копии включаются в исходники пакетов Cargo.
`dsm-reporter` (`crates/dsm-reporter`) — собственный крейт проекта, входящий
в основной продукт Just4Sense Mouse.

---

## 5. Оригинальные данные и системные ресурсы

- `data/model.json` (раскладки RU/EN/символы, параметры тепловой карты и
  декодера, курируемые подсказки `next_words`, быстрые ответы
  `quick_replies`), алгоритм декодера и состояние адаптации — оригинальные
  материалы проекта Just4Sense Mouse.
- Оверлей рисуется системными шрифтами Windows (`Segoe UI`,
  `Segoe UI Symbol`) через GDI; шрифты и изображения в пакет не входят и не
  распространяются.
- Проприетарные данные и модели Gboard (Google), SwiftKey (Microsoft),
  Яндекс.Клавиатуры не скачивались, не извлекались и не используются.

---

## Приложение A. Creative Commons Attribution 4.0 International (полный текст)

```text
Attribution 4.0 International

=======================================================================

Creative Commons Corporation ("Creative Commons") is not a law firm and
does not provide legal services or legal advice. Distribution of
Creative Commons public licenses does not create a lawyer-client or
other relationship. Creative Commons makes its licenses and related
information available on an "as-is" basis. Creative Commons gives no
warranties regarding its licenses, any material licensed under their
terms and conditions, or any related information. Creative Commons
disclaims all liability for damages resulting from their use to the
fullest extent possible.

Using Creative Commons Public Licenses

Creative Commons public licenses provide a standard set of terms and
conditions that creators and other rights holders may use to share
original works of authorship and other material subject to copyright
and certain other rights specified in the public license below. The
following considerations are for informational purposes only, are not
exhaustive, and do not form part of our licenses.

     Considerations for licensors: Our public licenses are
     intended for use by those authorized to give the public
     permission to use material in ways otherwise restricted by
     copyright and certain other rights. Our licenses are
     irrevocable. Licensors should read and understand the terms
     and conditions of the license they choose before applying it.
     Licensors should also secure all rights necessary before
     applying our licenses so that the public can reuse the
     material as expected. Licensors should clearly mark any
     material not subject to the license. This includes other CC-
     licensed material, or material used under an exception or
     limitation to copyright. More considerations for licensors:
    wiki.creativecommons.org/Considerations_for_licensors

     Considerations for the public: By using one of our public
     licenses, a licensor grants the public permission to use the
     licensed material under specified terms and conditions. If
     the licensor's permission is not necessary for any reason--for
     example, because of any applicable exception or limitation to
     copyright--then that use is not regulated by the license. Our
     licenses grant only permissions under copyright and certain
     other rights that a licensor has authority to grant. Use of
     the licensed material may still be restricted for other
     reasons, including because others have copyright or other
     rights in the material. A licensor may make special requests,
     such as asking that all changes be marked or described.
     Although not required by our licenses, you are encouraged to
     respect those requests where reasonable. More considerations
     for the public:
    wiki.creativecommons.org/Considerations_for_licensees

=======================================================================

Creative Commons Attribution 4.0 International Public License

By exercising the Licensed Rights (defined below), You accept and agree
to be bound by the terms and conditions of this Creative Commons
Attribution 4.0 International Public License ("Public License"). To the
extent this Public License may be interpreted as a contract, You are
granted the Licensed Rights in consideration of Your acceptance of
these terms and conditions, and the Licensor grants You such rights in
consideration of benefits the Licensor receives from making the
Licensed Material available under these terms and conditions.


Section 1 -- Definitions.

  a. Adapted Material means material subject to Copyright and Similar
     Rights that is derived from or based upon the Licensed Material
     and in which the Licensed Material is translated, altered,
     arranged, transformed, or otherwise modified in a manner requiring
     permission under the Copyright and Similar Rights held by the
     Licensor. For purposes of this Public License, where the Licensed
     Material is a musical work, performance, or sound recording,
     Adapted Material is always produced where the Licensed Material is
     synched in timed relation with a moving image.

  b. Adapter's License means the license You apply to Your Copyright
     and Similar Rights in Your contributions to Adapted Material in
     accordance with the terms and conditions of this Public License.

  c. Copyright and Similar Rights means copyright and/or similar rights
     closely related to copyright including, without limitation,
     performance, broadcast, sound recording, and Sui Generis Database
     Rights, without regard to how the rights are labeled or
     categorized. For purposes of this Public License, the rights
     specified in Section 2(b)(1)-(2) are not Copyright and Similar
     Rights.

  d. Effective Technological Measures means those measures that, in the
     absence of proper authority, may not be circumvented under laws
     fulfilling obligations under Article 11 of the WIPO Copyright
     Treaty adopted on December 20, 1996, and/or similar international
     agreements.

  e. Exceptions and Limitations means fair use, fair dealing, and/or
     any other exception or limitation to Copyright and Similar Rights
     that applies to Your use of the Licensed Material.

  f. Licensed Material means the artistic or literary work, database,
     or other material to which the Licensor applied this Public
     License.

  g. Licensed Rights means the rights granted to You subject to the
     terms and conditions of this Public License, which are limited to
     all Copyright and Similar Rights that apply to Your use of the
     Licensed Material and that the Licensor has authority to license.

  h. Licensor means the individual(s) or entity(ies) granting rights
     under this Public License.

  i. Share means to provide material to the public by any means or
     process that requires permission under the Licensed Rights, such
     as reproduction, public display, public performance, distribution,
     dissemination, communication, or importation, and to make material
     available to the public including in ways that members of the
     public may access the material from a place and at a time
     individually chosen by them.

  j. Sui Generis Database Rights means rights other than copyright
     resulting from Directive 96/9/EC of the European Parliament and of
     the Council of 11 March 1996 on the legal protection of databases,
     as amended and/or succeeded, as well as other essentially
     equivalent rights anywhere in the world.

  k. You means the individual or entity exercising the Licensed Rights
     under this Public License. Your has a corresponding meaning.


Section 2 -- Scope.

  a. License grant.

       1. Subject to the terms and conditions of this Public License,
          the Licensor hereby grants You a worldwide, royalty-free,
          non-sublicensable, non-exclusive, irrevocable license to
          exercise the Licensed Rights in the Licensed Material to:

            a. reproduce and Share the Licensed Material, in whole or
               in part; and

            b. produce, reproduce, and Share Adapted Material.

       2. Exceptions and Limitations. For the avoidance of doubt, where
          Exceptions and Limitations apply to Your use, this Public
          License does not apply, and You do not need to comply with
          its terms and conditions.

       3. Term. The term of this Public License is specified in Section
          6(a).

       4. Media and formats; technical modifications allowed. The
          Licensor authorizes You to exercise the Licensed Rights in
          all media and formats whether now known or hereafter created,
          and to make technical modifications necessary to do so. The
          Licensor waives and/or agrees not to assert any right or
          authority to forbid You from making technical modifications
          necessary to exercise the Licensed Rights, including
          technical modifications necessary to circumvent Effective
          Technological Measures. For purposes of this Public License,
          simply making modifications authorized by this Section 2(a)
          (4) never produces Adapted Material.

       5. Downstream recipients.

            a. Offer from the Licensor -- Licensed Material. Every
               recipient of the Licensed Material automatically
               receives an offer from the Licensor to exercise the
               Licensed Rights under the terms and conditions of this
               Public License.

            b. No downstream restrictions. You may not offer or impose
               any additional or different terms or conditions on, or
               apply any Effective Technological Measures to, the
               Licensed Material if doing so restricts exercise of the
               Licensed Rights by any recipient of the Licensed
               Material.

       6. No endorsement. Nothing in this Public License constitutes or
          may be construed as permission to assert or imply that You
          are, or that Your use of the Licensed Material is, connected
          with, or sponsored, endorsed, or granted official status by,
          the Licensor or others designated to receive attribution as
          provided in Section 3(a)(1)(A)(i).

  b. Other rights.

       1. Moral rights, such as the right of integrity, are not
          licensed under this Public License, nor are publicity,
          privacy, and/or other similar personality rights; however, to
          the extent possible, the Licensor waives and/or agrees not to
          assert any such rights held by the Licensor to the limited
          extent necessary to allow You to exercise the Licensed
          Rights, but not otherwise.

       2. Patent and trademark rights are not licensed under this
          Public License.

       3. To the extent possible, the Licensor waives any right to
          collect royalties from You for the exercise of the Licensed
          Rights, whether directly or through a collecting society
          under any voluntary or waivable statutory or compulsory
          licensing scheme. In all other cases the Licensor expressly
          reserves any right to collect such royalties.


Section 3 -- License Conditions.

Your exercise of the Licensed Rights is expressly made subject to the
following conditions.

  a. Attribution.

       1. If You Share the Licensed Material (including in modified
          form), You must:

            a. retain the following if it is supplied by the Licensor
               with the Licensed Material:

                 i. identification of the creator(s) of the Licensed
                    Material and any others designated to receive
                    attribution, in any reasonable manner requested by
                    the Licensor (including by pseudonym if
                    designated);

                ii. a copyright notice;

               iii. a notice that refers to this Public License;

                iv. a notice that refers to the disclaimer of
                    warranties;

                 v. a URI or hyperlink to the Licensed Material to the
                    extent reasonably practicable;

            b. indicate if You modified the Licensed Material and
               retain an indication of any previous modifications; and

            c. indicate the Licensed Material is licensed under this
               Public License, and include the text of, or the URI or
               hyperlink to, this Public License.

       2. You may satisfy the conditions in Section 3(a)(1) in any
          reasonable manner based on the medium, means, and context in
          which You Share the Licensed Material. For example, it may be
          reasonable to satisfy the conditions by providing a URI or
          hyperlink to a resource that includes the required
          information.

       3. If requested by the Licensor, You must remove any of the
          information required by Section 3(a)(1)(A) to the extent
          reasonably practicable.

       4. If You Share Adapted Material You produce, the Adapter's
          License You apply must not prevent recipients of the Adapted
          Material from complying with this Public License.


Section 4 -- Sui Generis Database Rights.

Where the Licensed Rights include Sui Generis Database Rights that
apply to Your use of the Licensed Material:

  a. for the avoidance of doubt, Section 2(a)(1) grants You the right
     to extract, reuse, reproduce, and Share all or a substantial
     portion of the contents of the database;

  b. if You include all or a substantial portion of the database
     contents in a database in which You have Sui Generis Database
     Rights, then the database in which You have Sui Generis Database
     Rights (but not its individual contents) is Adapted Material; and

  c. You must comply with the conditions in Section 3(a) if You Share
     all or a substantial portion of the contents of the database.

For the avoidance of doubt, this Section 4 supplements and does not
replace Your obligations under this Public License where the Licensed
Rights include other Copyright and Similar Rights.


Section 5 -- Disclaimer of Warranties and Limitation of Liability.

  a. UNLESS OTHERWISE SEPARATELY UNDERTAKEN BY THE LICENSOR, TO THE
     EXTENT POSSIBLE, THE LICENSOR OFFERS THE LICENSED MATERIAL AS-IS
     AND AS-AVAILABLE, AND MAKES NO REPRESENTATIONS OR WARRANTIES OF
     ANY KIND CONCERNING THE LICENSED MATERIAL, WHETHER EXPRESS,
     IMPLIED, STATUTORY, OR OTHER. THIS INCLUDES, WITHOUT LIMITATION,
     WARRANTIES OF TITLE, MERCHANTABILITY, FITNESS FOR A PARTICULAR
     PURPOSE, NON-INFRINGEMENT, ABSENCE OF LATENT OR OTHER DEFECTS,
     ACCURACY, OR THE PRESENCE OR ABSENCE OF ERRORS, WHETHER OR NOT
     KNOWN OR DISCOVERABLE. WHERE DISCLAIMERS OF WARRANTIES ARE NOT
     ALLOWED IN FULL OR IN PART, THIS DISCLAIMER MAY NOT APPLY TO YOU.

  b. TO THE EXTENT POSSIBLE, IN NO EVENT WILL THE LICENSOR BE LIABLE
     TO YOU ON ANY LEGAL THEORY (INCLUDING, WITHOUT LIMITATION,
     NEGLIGENCE) OR OTHERWISE FOR ANY DIRECT, SPECIAL, INDIRECT,
     INCIDENTAL, CONSEQUENTIAL, PUNITIVE, EXEMPLARY, OR OTHER LOSSES,
     COSTS, EXPENSES, OR DAMAGES ARISING OUT OF THIS PUBLIC LICENSE OR
     USE OF THE LICENSED MATERIAL, EVEN IF THE LICENSOR HAS BEEN
     ADVISED OF THE POSSIBILITY OF SUCH LOSSES, COSTS, EXPENSES, OR
     DAMAGES. WHERE A LIMITATION OF LIABILITY IS NOT ALLOWED IN FULL OR
     IN PART, THIS LIMITATION MAY NOT APPLY TO YOU.

  c. The disclaimer of warranties and limitation of liability provided
     above shall be interpreted in a manner that, to the extent
     possible, most closely approximates an absolute disclaimer and
     waiver of all liability.


Section 6 -- Term and Termination.

  a. This Public License applies for the term of the Copyright and
     Similar Rights licensed here. However, if You fail to comply with
     this Public License, then Your rights under this Public License
     terminate automatically.

  b. Where Your right to use the Licensed Material has terminated under
     Section 6(a), it reinstates:

       1. automatically as of the date the violation is cured, provided
          it is cured within 30 days of Your discovery of the
          violation; or

       2. upon express reinstatement by the Licensor.

     For the avoidance of doubt, this Section 6(b) does not affect any
     right the Licensor may have to seek remedies for Your violations
     of this Public License.

  c. For the avoidance of doubt, the Licensor may also offer the
     Licensed Material under separate terms or conditions or stop
     distributing the Licensed Material at any time; however, doing so
     will not terminate this Public License.

  d. Sections 1, 5, 6, 7, and 8 survive termination of this Public
     License.


Section 7 -- Other Terms and Conditions.

  a. The Licensor shall not be bound by any additional or different
     terms or conditions communicated by You unless expressly agreed.

  b. Any arrangements, understandings, or agreements regarding the
     Licensed Material not stated herein are separate from and
     independent of the terms and conditions of this Public License.


Section 8 -- Interpretation.

  a. For the avoidance of doubt, this Public License does not, and
     shall not be interpreted to, reduce, limit, restrict, or impose
     conditions on any use of the Licensed Material that could lawfully
     be made without permission under this Public License.

  b. To the extent possible, if any provision of this Public License is
     deemed unenforceable, it shall be automatically reformed to the
     minimum extent necessary to make it enforceable. If the provision
     cannot be reformed, it shall be severed from this Public License
     without affecting the enforceability of the remaining terms and
     conditions.

  c. No term or condition of this Public License will be waived and no
     failure to comply consented to unless expressly agreed to by the
     Licensor.

  d. Nothing in this Public License constitutes or may be interpreted
     as a limitation upon, or waiver of, any privileges and immunities
     that apply to the Licensor or You, including from the legal
     processes of any jurisdiction or authority.


=======================================================================

Creative Commons is not a party to its public
licenses. Notwithstanding, Creative Commons may elect to apply one of
its public licenses to material it publishes and in those instances
will be considered the “Licensor.” The text of the Creative Commons
public licenses is dedicated to the public domain under the CC0 Public
Domain Dedication. Except for the limited purpose of indicating that
material is shared under a Creative Commons public license or as
otherwise permitted by the Creative Commons policies published at
creativecommons.org/policies, Creative Commons does not authorize the
use of the trademark "Creative Commons" or any other trademark or logo
of Creative Commons without its prior written consent including,
without limitation, in connection with any unauthorized modifications
to any of its public licenses or any other arrangements,
understandings, or agreements concerning use of licensed material. For
the avoidance of doubt, this paragraph does not form part of the
public licenses.

Creative Commons may be contacted at creativecommons.org.
```
