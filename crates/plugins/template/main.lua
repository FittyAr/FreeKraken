-- {{name}}: plugin de FreeKraken.
--
-- main.lua devuelve una tabla con las funciones que la app llama según lo
-- que declara manifest.toml. Corre en una sandbox de Lua 5.4: sin io, os
-- ni red; solo la API freekraken.* que permiten los permisos.

local M = {}

M.commands = {
  -- ctx.target: "palette", "commit" (ctx.oid), "branch" (ctx.name) o
  -- "file" (ctx.path); ctx.repo: carpeta del repo activo.
  hello = function(ctx)
    local head = freekraken.repo.head()
    local where = ctx.name or head.branch or head.oid
    freekraken.notify(freekraken.t("messages.hello", {
      greeting = freekraken.settings.greeting,
      where = where,
    }))
  end,
}

M.hooks = {
  repo_opened = function(ctx)
    freekraken.log.info("repo abierto: " .. ctx.repo)
  end,
}

return M
