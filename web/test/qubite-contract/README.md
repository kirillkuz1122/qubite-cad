# Контракт Qubite ↔ CAD: локальная проверка

Этот тест расширяет синтетическую оболочку из web/test/workbench.mjs (#33). Он берёт **неизменённые**
API-клиент, токены и локальные шрифты, LookProvider, EdgeBack и app-history из
[kirillkuz1122/qubite @ 49baf61d](https://github.com/kirillkuz1122/qubite/commit/49baf61d043b9c5794491890871c7740588d045f).
Маленький React/TanStack-хост монтирует CAD через настоящий mountQubiteCadRoute и подаёт Caddy CSP
из того же checkout. Пакетный API и оформление не копируются в CAD. Используются реальный Chromium,
нативный web_command/OCCT и два синтетических чертежа монтажной пластины.

**Граница проверки:** модуль в Qubite не зарегистрирован; AppShell, реальные сессии, серверные
гранты/ACL и PostgreSQL не запускаются. Стенд в памяти имитирует только ответы host API и проверяет
заголовки, а не безопасность настоящего API. Контейнер для жеста Back в стенде передаёт в настоящий
EdgeBack отдельный публичный DOM без содержимого CAD. Штатный AppShell всё ещё должен явно исключить
частный контент из кэша preview; тест не утверждает, что это уже сделано. Не выставлять fixture в сеть.

## Запуск

Нужны Node/npm, локальный Chromium (либо chrome-headless-shell) и уже собранный CAD worker
(cargo build --locked --example web_command в CAD). Отдельный чистый checkout Qubite можно
сделать без сборки и без установки пакетов внутри него:

~~~sh
pin=49baf61d043b9c5794491890871c7740588d045f
git init /tmp/qubite-host-source
git -C /tmp/qubite-host-source remote add origin https://github.com/kirillkuz1122/qubite.git
git -C /tmp/qubite-host-source config remote.origin.promisor true
git -C /tmp/qubite-host-source config remote.origin.partialclonefilter blob:none
git -C /tmp/qubite-host-source fetch --depth=1 --filter=blob:none origin "$pin"
git -C /tmp/qubite-host-source sparse-checkout set --no-cone --stdin <<'PATHS'
/apps/web/src/app/EdgeBack.tsx
/apps/web/src/app/app-history.ts
/apps/web/src/app/app.css
/deploy/pi/qubite.caddy
/packages/api-client/src/
/packages/motion/src/
/packages/ui/src/
/packages/ui/fonts/
PATHS
git -C /tmp/qubite-host-source checkout --detach "$pin"
~~~

Из корня CAD, после проверки lock-файла, установить только зависимости теста
(скрипты зависимостей и загрузка браузера отключены), затем запустить:

~~~sh
PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1 npm ci --prefix web/test/qubite-contract --ignore-scripts --no-audit --no-fund
QUBITE_HOST_SOURCE=/tmp/qubite-host-source \
QUBITE_WEB_COMMAND="$PWD/target/debug/examples/web_command" \
QUBITE_TEST_BROWSER_PATH=/path/to/chromium \
node web/test/qubite-contract/run.mjs
~~~

Проверяются отсутствие CAD до живого гранта, просмотр без записи, CSRF и закрепление аккаунта
на реальном клиенте, успешное сохранение, конфликт ревизии без ложного выхода, отмена сетевых
запросов при отзыве записи/смене проекта, очистка после отзыва чтения/смены аккаунта, политика на
разные проекты, реальный кириллический Fira Code, тёмная/светлая темы, ширина 360 px, реальный
тактильный Back Chromium и пустой от частных данных preview. Внешние запросы и нарушения CSP
роняют тест. Физический Android/Firefox, нагрузка Raspberry Pi и развёртывание не проверяются.
