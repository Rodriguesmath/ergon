lang: 1
effects: [http:127.0.0.1, write:dist/*]
http GET http://127.0.0.1:8123/tag | .tag_name -> tag
write dist/TAG = $tag
return $tag
