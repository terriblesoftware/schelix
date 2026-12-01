; schelix: textobjects for SuperCollider
; maf/mif function { … }, mat/mit class, maa/mia argument, mac/mic comment;
; ]f [f ]t [t ]a [a ]c [c jump between them

(function_block
  (_)* @function.inside) @function.around

(class_def
  (_)* @class.inside) @class.around

(parameter_list
  (argument) @parameter.inside)

(argument_calls
  [(named_argument) (unnamed_argument)] @parameter.inside)

[
  (line_comment)
  (block_comment)
] @comment.inside

(line_comment)+ @comment.around

(block_comment) @comment.around
