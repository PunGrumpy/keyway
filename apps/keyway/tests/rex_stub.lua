-- The parts of `rex` that integrations/rex/keyway.lua uses, for rex.py, which writes Lua chunks to
-- stdin and reads one line of JSON for each. Each chunk is its length on a line, then its text.
-- `rex.exec` and `rex.json.decode` ask rex.py, which answers with a chunk too. Every call the
-- integration makes is recorded in `rex._calls`.
--
-- Usage: luajit rex_stub.lua <home> <directory of keyway.lua>

local home, integration = arg[1], arg[2]

local real_getenv = os.getenv
os.getenv = function(name)
  if name == "HOME" then
    return home
  end
  return real_getenv(name)
end

local encode

local function quoted(text)
  return '"' .. text:gsub('[%c"\\]', function(char)
    return ("\\u%04x"):format(char:byte())
  end) .. '"'
end

-- A table with keys 1 to n is an array, any other an object, as `rex.json.encode` has it.
local function encode_table(value)
  local pairs_seen, fields, items = 0, {}, {}
  for key, field in pairs(value) do
    pairs_seen = pairs_seen + 1
    fields[pairs_seen] = quoted(tostring(key)) .. ":" .. encode(field)
  end
  if #value == 0 or #value ~= pairs_seen then
    return "{" .. table.concat(fields, ",") .. "}"
  end
  for at, item in ipairs(value) do
    items[at] = encode(item)
  end
  return "[" .. table.concat(items, ",") .. "]"
end

function encode(value)
  local kind = type(value)
  if kind == "nil" then
    return "null"
  elseif kind == "boolean" then
    return tostring(value)
  elseif kind == "number" then
    return ("%.17g"):format(value)
  elseif kind == "string" then
    return quoted(value)
  elseif kind == "table" then
    return encode_table(value)
  end
  return quoted("<" .. kind .. ">")
end

local function tell(message)
  io.stdout:write(encode(message), "\n")
  io.stdout:flush()
end

local function hear()
  local size = io.stdin:read("*l")
  if size == nil then
    os.exit(0)
  end
  return assert(loadstring(io.stdin:read(tonumber(size))))
end

local function ask(question)
  tell(question)
  return hear()()
end

local calls = {}
local function record(call)
  calls[#calls + 1] = call
end

rex = {
  _calls = calls,
  _actions = {},
  _answers = {},
  action = function(spec)
    table.insert(rex._actions, spec)
  end,
  session = {
    new_window = function(args)
      record{ call = "new_window", args = args }
      return { window_id = "window:1", block_ids = { "block:1" }, revision = 1 }
    end,
    new_layer = function(args)
      record{ call = "new_layer", args = args }
      return { block_ids = { "block:2" }, revision = 2 }
    end,
  },
  ui = {
    pick = function(spec)
      record{ call = "pick", args = spec }
      local answer = table.remove(rex._answers, 1)
      if answer == nil then
        error("rex.ui.pick was called with no answer scripted", 0)
      end
      return unpack(answer, 1, 3)
    end,
  },
  log = function(level, message)
    record{ call = "log", level = level, message = message }
  end,
  json = {
    decode = function(text)
      return ask{ ask = "decode", text = text }
    end,
  },
  exec = function(argv, opts)
    record{ call = "exec", argv = argv, opts = opts }
    return ask{ ask = "exec", argv = argv }
  end,
}

package.path = integration .. "/?.lua"

while true do
  local chunk = hear()
  local ok, value = pcall(chunk)
  tell{ ok = ok, value = value }
end
