# Answers one line of a client in the server's place, whatever the reason no server runs.
# The caller sets what it says:
#   text      why there is no server and what to do, at most three sentences
#   tool      the one tool it offers, or nothing; a call of it ends this with status 3
#   versions  the protocol versions of the server that takes the connection over, or
#             nothing when none does: then the client's own version is as good as any
answer() {
  printf '%s\n' "$1" | LC_ALL=C TEXT=$text TOOL=$tool VERSIONS=$versions awk '
    function quoted(text) {
      gsub(/[^ -~]/, "?", text)
      gsub(/["\\]/, "\\\\&", text)
      return "\"" text "\""
    }
    function said(text, refused) {
      return "{\"content\":[{\"type\":\"text\",\"text\":" quoted(text) "}],\"isError\":" refused "}"
    }
    {
      rest = $0
      while (match(rest, /"([^"\\]|\\.)*"|[][{}:,]|[^][{}:," \t\r]+/)) {
        token = substr(rest, RSTART, RLENGTH)
        rest = substr(rest, RSTART + RLENGTH)
        if (token == "{" || token == "[") { depth++; key = "" }
        else if (token == "}" || token == "]") depth--
        else if (token == ":") key = last
        else if (token == ",") key = ""
        else {
          if (key != "" && !((depth, key) in held)) held[depth, key] = token
          last = token
          key = ""
        }
      }
      id = held[1, "\"id\""]
      method = held[1, "\"method\""]
      if (id !~ /^("|-?[0-9]|null$)/) exit

      text = ENVIRON["TEXT"]
      tool = ENVIRON["TOOL"]
      versions = ENVIRON["VERSIONS"]
      if (method == "\"initialize\"") {
        asked = held[2, "\"protocolVersion\""]
        spoken = asked ~ /^"/ && (versions == "" || index(versions, asked))
        version = spoken ? asked : "\"@VERSION@\""
        result = "{\"protocolVersion\":" version ",\"capabilities\":{\"tools\":{\"listChanged\":true}},\"serverInfo\":{\"name\":\"@NAME@\",\"version\":\"stand-in\"},\"instructions\":" quoted(text) "}"
      } else if (method == "\"ping\"") result = "{}"
      else if (method == "\"tools/list\"") {
        tools = tool == "" ? "" : "{\"name\":" quoted(tool) ",\"description\":" quoted(text) ",\"inputSchema\":{\"type\":\"object\",\"properties\":{},\"additionalProperties\":false}}"
        result = "{\"tools\":[" tools "]}"
      } else if (method == "\"tools/call\"") {
        again = tool != "" && held[2, "\"name\""] == quoted(tool)
        result = again ? said("The build has started again. The tools come to this session when it is done.", "false") : said("Nothing was done. " text, "true")
      }
      if (result != "") print "{\"jsonrpc\":\"2.0\",\"id\":" id ",\"result\":" result "}"
      else print "{\"jsonrpc\":\"2.0\",\"id\":" id ",\"error\":{\"code\":@METHOD_NOT_FOUND@,\"message\":" quoted("no such method here: until the harness runs, this answers initialize, ping, tools/list and tools/call") "}}"
      exit (again ? 3 : 0)
    }'
}
