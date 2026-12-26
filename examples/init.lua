-- Put this in ~/.luce/init.lua. It runs whenever Luce opens.
-- Finishing a book leaves a page to write about it.
luce.on("item.changed", function(news)
  local item = luce.call("item.get", { id = news.item })
  if item.kind ~= "book" or not item.finished then return end
  local title = "After " .. item.title
  for _, page in ipairs(luce.call("library.list", { kind = "page" })) do
    if page.title == title then return end
  end
  luce.call("page.create", { title = title, folder = "Finished" })
end)
