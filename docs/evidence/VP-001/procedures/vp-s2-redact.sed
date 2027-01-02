# The VP-S2 path filter (vp-s2-linux.sh, and the VP-S2 workflow step around
# it), run with LC_ALL=C.UTF-8 so it reads characters, not bytes. One
# explicit character set stands for white space in both this file and
# `redactPaths` (vp-s2-observations.mjs): tab, line feed, vertical tab, form
# feed, carriage return, space, U+00A0, U+1680, U+2000 to U+200A, U+2028,
# U+2029, U+202F, U+205F, U+3000 and U+FEFF; a path ends at one of them or
# at " ' ( ) < > [ ] { } `, and in sed a byte that is not valid UTF-8 ends a
# path too. It replaces with `<path>`: an absolute path, `file:/` URI or
# drive path right after a double quote, single quote or backquote, up to the
# matching one, spaces included; any `file:/` URI; a
# path glued to a command-line flag (`-I/home/x`, `--sysroot=/opt`,
# `-IC:\x`) after any character that is not a letter, digit or one of
# `_ . ~ % / @ + : -`; an absolute POSIX path (any number of leading
# slashes) after such a character; a path right after a `:` and one slash,
# or three or more (never `://`, a web address); a
# drive path (`C:\x`). It may redact part of an unusual web address
# (`https://[::1]/a`, `tauri://localhost/#/view`, `?next=/page`); plain
# `https://host/x` and `tauri://localhost/x` stay. Not covered: a relative
# path, `~`, a path glued to a word (`a/tmp/x`). The same rules, in the same
# order, as `redactPaths`, except that these also take a path after three or
# more leading slashes, which `redactPaths` leaves (VP-S15's `redactLine`
# adds it); a test checks both agree on generated lines, and another that
# this file redacts any number of leading slashes.
s#"([Ff][Ii][Ll][Ee]:/|/|[A-Za-z]:\\)[^"]*#"<path>#g
s#'([Ff][Ii][Ll][Ee]:/|/|[A-Za-z]:\\)[^']*#'<path>#g
s#`([Ff][Ii][Ll][Ee]:/|/|[A-Za-z]:\\)[^`]*#`<path>#g
s#[Ff][Ii][Ll][Ee]:/[^]\t\n\v\f\r                  　﻿"'()<>{}`[]*#<path>#g
s#(^|[^A-Za-z0-9_.~%/@+:-])(-{1,2}[A-Za-z][A-Za-z0-9-]*=?)/+[^]/\t\n\v\f\r                  　﻿"'()<>{}`[][^]\t\n\v\f\r                  　﻿"'()<>{}`[]*#\1\2<path>#g
s#(^|[^A-Za-z0-9_.~%/@+:-])(-{1,2}[A-Za-z][A-Za-z0-9-]*=?)[A-Za-z]:\\[^]\t\n\v\f\r                  　﻿"'()<>{}`[]*#\1\2<path>#g
s#(^|[^A-Za-z0-9_.~%/@+:-])/+[^]/\t\n\v\f\r                  　﻿"'()<>{}`[][^]\t\n\v\f\r                  　﻿"'()<>{}`[]*#\1<path>#g
s#:(/|///+)[^]/\t\n\v\f\r                  　﻿"'()<>{}`[][^]\t\n\v\f\r                  　﻿"'()<>{}`[]*#:<path>#g
s#(^|[^A-Za-z0-9_.~%/@+-])[A-Za-z]:\\[^]\t\n\v\f\r                  　﻿"'()<>{}`[]*#\1<path>#g
