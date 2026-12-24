-- Many scripts load a folder like this, and call it what they like.
local themes = {}
for _, theme in script:GetChildren() do
	if theme:IsA("ModuleScript") and theme.Name ~= "Default" then
		themes[theme.Name] = require(theme)
	end
end
return themes
