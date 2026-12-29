# Профилировщик Zerqon и формат spark

Профилировщик показывает, на что сервер тратит время процессора. В Linux он получает данные через `perf_event_open`. Код написан на Rust и использует библиотеки `perf-event2` и `backtrace`. Обе доступны по лицензии MIT или Apache-2.0.

Zerqon сохраняет отчёты в формате `SamplerData` из [проекта spark, версия 7ffae3d7](https://github.com/lucko/spark/tree/7ffae3d7ceb69df95480fd03e3f89d979c780fd8/spark-common/src/main/proto/spark). Права на spark принадлежат его авторам. Лицензия spark — GPL-3.0. Лицензия Zerqon — GPL-3.0-only.

Для проверки отчётов тест скачивает описание формата и компилятор в `.cache/`. Java-код spark и async-profiler в поставку не входят.

В отчёте указаны имя `Linux perf_event_open CPU-clock` и номер движка `2`. Код чтения protobuf сохраняет этот номер. Сам spark может показать его как неизвестный. Значения `JAVA` и `ASYNC` Zerqon не использует.
