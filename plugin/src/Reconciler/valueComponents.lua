--[[

valueComponents

Returns numeric components in a fixed order for composite value comparisons.

--]]

return function(value): { number }?
	const valueType = typeof(value)
	if valueType == "Vector2" then
		return { value.X, value.Y }
	elseif valueType == "Vector3" then
		return { value.X, value.Y, value.Z }
	elseif valueType == "Color3" then
		return { value.R, value.G, value.B }
	elseif valueType == "CFrame" then
		return { value:GetComponents() }
	elseif valueType == "NumberRange" then
		return { value.Min, value.Max }
	elseif valueType == "UDim" then
		return { value.Scale, value.Offset }
	elseif valueType == "UDim2" then
		return { value.X.Scale, value.X.Offset, value.Y.Scale, value.Y.Offset }
	elseif valueType == "Rect" then
		return { value.Min.X, value.Min.Y, value.Max.X, value.Max.Y }
	elseif valueType == "Ray" then
		const origin, direction = value.Origin, value.Direction
		return { origin.X, origin.Y, origin.Z, direction.X, direction.Y, direction.Z }
	elseif valueType == "NumberSequence" then
		const numbers = {}
		for _, keypoint in value.Keypoints do
			table.insert(numbers, keypoint.Time)
			table.insert(numbers, keypoint.Value)
			table.insert(numbers, keypoint.Envelope)
		end
		return numbers
	elseif valueType == "ColorSequence" then
		const numbers = {}
		for _, keypoint in value.Keypoints do
			table.insert(numbers, keypoint.Time)
			table.insert(numbers, keypoint.Value.R)
			table.insert(numbers, keypoint.Value.G)
			table.insert(numbers, keypoint.Value.B)
		end
		return numbers
	end
	return nil
end
