A made EPUB 3 with a media overlay, for tests in `crates/ingest`, `src/store` and `src/voice`.
Each test zips these files with `META-INF/container.xml` (pointing at `OEBPS/content.opf`) and
its own `OEBPS/audio/told.wav`: chapter 1 is narrated (a heading clip, three word clips, a
sentence clip and a paragraph clip, 0 to 8 s), chapter 2 has none.
