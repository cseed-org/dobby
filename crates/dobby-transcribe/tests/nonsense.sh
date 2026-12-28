#!/bin/sh
# Stands in for the process, and does what the real one never should. The name of the model says what.
# Afterwards it stays, so that Dobby has to notice it by itself.
PATH=/usr/bin:/bin
read -r start
case $start in
*unready*) echo '{"event":"done"}' ;;
*babbles*) echo 'a secret word' ;;
*hasty*)
    echo '{"event":"ready"}'
    # Done as soon as something arrives, though the recording goes on.
    head -c 4 >/dev/null
    echo '{"event":"done"}'
    ;;
*floods*)
    echo '{"event":"ready"}'
    exec yes '{"event":"segment","start_ms":0,"end_ms":1,"text":"a secret word"}'
    ;;
*full*)
    echo '{"event":"ready"}'
    # As soon as something arrives.
    head -c 4 >/dev/null
    echo '{"event":"failed","reason":"memory_full"}'
    ;;
*deaf*)
    exec <&-
    echo '{"event":"ready"}'
    ;;
esac
exec sleep 60
