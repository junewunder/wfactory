# Asks the factory's guards about a @ABOUT@, with what git hands over. It asks a build that is
# there and never builds one, by the same rules as the agent apps' hook launcher: in a lane's
# session the run's own program, else this checkout's release build unless it holds a stranger's
# code, else the main checkout's, else a run's copy. Only a build that says so refuses: one that
# fails in any other way is passed over, and with none left git goes on after one line.
given=
if [ @HOOK@ = pre-push ]; then
  given=$(cat) || exit 1
  [ -n "$given" ] || exit 0
fi

@WHOSE@
builds() (
  if [ -n "$WF_SUBMIT" ]; then
    eval "set -- $WF_SUBMIT" && printf '%s\n' "$1"
    return
  fi
  top=$(git rev-parse --show-toplevel)
  unset $(git rev-parse --local-env-vars)
  cd "$top" || return
  holds=$(whose "$top")
  main=$(main_checkout)
  builds_to_start
) 2>/dev/null

IFS='
'
for built in $(builds); do
  said=$(printf '%s\n' "$given" | "$built" @COMMAND@ @HOOK@ "$@" 2>&1 >/dev/null)
  ended=$?
  case $ended in
  0 | @REFUSES_EXIT@)
    [ -z "$said" ] || printf '%s\n' "$said" >&2
    [ $ended -eq 0 ] || exit 1
    exit 0
    ;;
  esac
done
echo "@NOTICE@" >&2
exit 0
