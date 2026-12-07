-- Заметки из форм приходили с CRLF; приводим к LF.
UPDATE attempts
SET note = replace(replace(note, E'\r\n', E'\n'), E'\r', E'\n')
WHERE note LIKE E'%\r%';
