// Tags everything new in the library "unread". Copy this folder into ~/.luce/plugins to use it.
luce.on("item.added", ({ item }) => {
  const { tags } = luce.call("item.get", { id: item });
  luce.call("item.set", { id: item, tags: [...tags, "unread"] });
  luce.log("tagged", item);
});
