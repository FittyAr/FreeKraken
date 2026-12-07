-- conventional-commits: mensajes de commit «tipo(ámbito)!: descripción».
--
-- Propone el mensaje según los archivos preparados, avisa (o cancela el
-- commit) si no sigue el formato, muestra el tipo de cada commit en una
-- columna del grafo y ofrece un formulario para escribirlo por partes.

local M = {}

-- Tipos aceptados (ajuste «types», separados por comas).
local function types()
  local list = {}
  for kind in string.gmatch(freekraken.settings.types, "[^,%s]+") do
    list[#list + 1] = kind
  end
  return list
end

local function is_known(kind)
  for _, known in ipairs(types()) do
    if known == kind then
      return true
    end
  end
  return false
end

-- Separa la primera línea en tipo, ámbito, «!» y descripción.
local function parse(message)
  local first = message:match("^[^\n]*") or ""
  local kind, rest = first:match("^(%a+)(.*)$")
  if not kind then
    return nil
  end
  local scope = rest:match("^%(([^)]+)%)")
  if scope then
    rest = rest:sub(#scope + 3)
  end
  local breaking = rest:sub(1, 1) == "!"
  if breaking then
    rest = rest:sub(2)
  end
  local description = rest:match("^: (.+)$")
  if not description then
    return nil
  end
  return { type = kind, scope = scope, breaking = breaking, description = description }
end

local function format(kind, scope, breaking, description)
  local head = kind
  if scope and scope ~= "" then
    head = head .. "(" .. scope .. ")"
  end
  if breaking then
    head = head .. "!"
  end
  return head .. ": " .. description
end

-- Mensajes que git genera y no hay que tocar.
local function is_generated(message)
  return message:match("^Merge ") or message:match('^Revert "')
    or message:match("^fixup! ") or message:match("^squash! ")
end

local function all(files, predicate)
  for _, file in ipairs(files) do
    if not predicate(file) then
      return false
    end
  end
  return true
end

-- Tipo probable según las rutas cambiadas.
local function guess_type(files)
  if #files == 0 then
    return "chore"
  end
  if all(files, function(f) return f:match("%.md$") or f:match("^docs/") end) then
    return "docs"
  end
  if all(files, function(f)
    return f:match("^tests?/") or f:match("/tests?/") or f:match("_test%.") or f:match("%.test%.")
  end) then
    return "test"
  end
  if all(files, function(f) return f:match("^%.github/") or f:match("^%.gitlab") or f:match("^ci/") end) then
    return "ci"
  end
  if all(files, function(f)
    return f:match("Cargo%.toml$") or f:match("Cargo%.lock$") or f:match("package%.json$")
      or f:match("%-lock%.") or f:match("%.lock$")
  end) then
    return "build"
  end
  return "feat"
end

-- Primera carpeta común a todos los archivos (el ámbito).
local function common_scope(files)
  local scope
  for _, file in ipairs(files) do
    local dir = file:match("^([^/]+)/")
    if not dir or (scope and scope ~= dir) then
      return nil
    end
    scope = dir
  end
  return scope
end

M.commit_message = function(ctx)
  local current = ctx.message or ""
  local parsed = parse(current)
  if parsed and is_known(parsed.type) then
    return nil -- ya sigue el formato
  end
  local files = ctx.staged or {}
  if #files == 0 then
    files = ctx.unstaged or {}
  end
  local description = current:match("^[^\n]*") or ""
  if description == "" then
    if #files == 1 then
      description = freekraken.t("message.update_one", { file = files[1]:match("[^/]+$") })
    else
      description = freekraken.t("message.update_many", { count = tostring(#files) })
    end
  end
  local body = current:match("^[^\n]*\n(.*)$")
  local message = format(guess_type(files), common_scope(files), false, description)
  if body and body:match("%S") then
    message = message .. "\n\n" .. body:gsub("^\n+", "")
  end
  return message
end

M.hooks = {
  before_commit = function(ctx)
    local mode = freekraken.settings.mode
    local message = ctx.message or ""
    if mode == "off" or is_generated(message) then
      return true
    end
    local parsed = parse(message)
    if parsed and is_known(parsed.type) then
      return true
    end
    local reason = freekraken.t("check.invalid", { types = table.concat(types(), ", ") })
    if mode == "block" then
      return false, reason
    end
    freekraken.notify(reason, "warning")
    return true
  end,
}

M.columns = {
  type = function(commits)
    local cells = {}
    for _, commit in ipairs(commits) do
      local parsed = parse(commit.summary)
      if parsed then
        cells[commit.oid] = parsed.breaking and (parsed.type .. "!") or parsed.type
      end
    end
    return cells
  end,
}

M.commands = {
  explain = function(ctx)
    local commit = freekraken.repo.commit(ctx.oid)
    local parsed = parse(commit.summary)
    if not parsed then
      freekraken.notify(freekraken.t("explain.none"), "warning")
      return
    end
    local key = parsed.breaking and "explain.breaking" or "explain.parts"
    freekraken.notify(freekraken.t(key, {
      type = parsed.type,
      scope = parsed.scope or "-",
      description = parsed.description,
    }))
  end,
}

-- Formulario: tipo, ámbito, descripción, cuerpo y «rompe compatibilidad».
local function compose_form(values, error)
  local blocks = {
    { type = "text", text = freekraken.t("compose.intro"), style = "muted" },
  }
  if error then
    blocks[#blocks + 1] = { type = "text", text = error, style = "error" }
  end
  blocks[#blocks + 1] = {
    type = "form",
    id = "message",
    submit = freekraken.t("compose.submit"),
    fields = {
      { id = "type", label = freekraken.t("compose.type"), kind = "choice",
        options = types(), value = values.type or types()[1] },
      { id = "scope", label = freekraken.t("compose.scope"), value = values.scope or "",
        placeholder = freekraken.t("compose.scope_placeholder") },
      { id = "description", label = freekraken.t("compose.description"),
        value = values.description or "" },
      { id = "body", label = freekraken.t("compose.body"), value = values.body or "" },
      { id = "breaking", label = freekraken.t("compose.breaking"), kind = "bool",
        value = values.breaking or false },
    },
  }
  return { blocks = blocks }
end

M.panels = {
  compose = {
    render = function()
      return compose_form({})
    end,
    on_event = function(event)
      if event.type ~= "submit" then
        return nil
      end
      local v = event.values
      local description = (v.description or ""):match("^%s*(.-)%s*$")
      if description == "" then
        return compose_form(v, freekraken.t("compose.missing_description"))
      end
      local message = format(v.type, (v.scope or ""):match("^%s*(.-)%s*$"), v.breaking, description)
      local body = (v.body or ""):match("^%s*(.-)%s*$")
      if body ~= "" then
        message = message .. "\n\n" .. body
      end
      freekraken.ui.set_commit_message(message)
      return {
        blocks = {
          { type = "text", text = freekraken.t("compose.done") },
          { type = "text", text = message, style = "mono" },
        },
      }
    end,
  },
}

-- Para los tests del plugin.
M._parse = parse
M._guess_type = guess_type

return M
