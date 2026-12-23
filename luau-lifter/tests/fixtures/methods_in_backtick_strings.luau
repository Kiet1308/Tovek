return function(report, group, count)
	report.title = `{group}\n{("-"):rep(#group)}`
	report.total = ("%s %d"):format(group, ("7"):rep(count))
	report:Reply(`{("="):rep(count)}`)
	return `{group}: {("."):rep(count)}`
end
